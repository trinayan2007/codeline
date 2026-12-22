//! MCP server: exposes the mask's read and edit tools over JSON-RPC 2.0.
//!
//! Transports, sharing one dispatch:
//!   * stdio: newline-delimited JSON-RPC.
//!   * streamable HTTP: a single POST endpoint, `/mcp` on 127.0.0.1,
//!     returning `application/json`, with required bearer-token auth. Any
//!     Origin header that is present must be local; batches are capped at
//!     `MAX_BATCH` calls.
//!
//! With `--read-only`, the write tools are left out of `tools/list` and
//! refused by `tools/call`.
//!
//! Protocol notes:
//!   * stdout carries only protocol messages; all logging goes to stderr.
//!   * Notifications (no `id`) get no response (HTTP: 202 Accepted).
//!   * Only `tools` is advertised; `resources/list` and `prompts/list` are
//!     answered with empty lists for clients that probe them.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::mask::Mask;
use crate::netguard;

/// Handles one JSON-RPC message. Returns `None` for notifications.
fn handle_message(mask: &mut Mask, msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);

    let reply = match method {
        "initialize" => {
            let version = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            ok(&id, json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "codeline", "version": env!("CARGO_PKG_VERSION") }
            }))
        }
        "ping" => ok(&id, json!({})),
        "tools/list" => ok(&id, json!({ "tools": tool_definitions(mask.is_read_only()) })),
        "resources/list" => ok(&id, json!({ "resources": [] })),
        "prompts/list" => ok(&id, json!({ "prompts": [] })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let started = std::time::Instant::now();
            let result = if mask.is_read_only() && WRITE_TOOLS.contains(&name) {
                Err(anyhow::anyhow!("`{name}` is not available: the server is read-only"))
            } else {
                crate::text::call_tool_text(mask, name, &args)
            };
            let (text, is_error) = match result {
                Ok(text) => (text, false),
                Err(e) => (format!("error: {e}"), true),
            };
            // For code-reading calls, also record the size of the files the
            // returned nodes belong to; `codeline stats` reports both.
            let whole = match name {
                "read" | "context" | "outline" => code_file_bytes(mask, &args),
                _ => None,
            };
            crate::usage::log(mask.root(), name, text.len(), started.elapsed().as_millis(), !is_error, whole);
            ok(&id, json!({
                "content": [{ "type": "text", "text": text }],
                "isError": is_error
            }))
        }
        other => err(&id, -32601, &format!("method not found: {other}")),
    };
    Some(reply)
}

/// Total size of the distinct files containing the nodes named in `args`.
/// `None` if a name does not resolve or names a directory.
fn code_file_bytes(mask: &Mask, args: &Value) -> Option<usize> {
    let names: Vec<String> = match (args.get("symbol"), args.get("symbols"), args.get("path")) {
        (Some(Value::Array(a)), _, _) | (_, Some(Value::Array(a)), _) => {
            a.iter().filter_map(Value::as_str).map(str::to_string).collect()
        }
        (Some(Value::String(one)), _, _) | (_, _, Some(Value::String(one))) => vec![one.clone()],
        _ => return None,
    };
    let mut files: Vec<String> = Vec::new();
    for n in names {
        let id = mask.resolve(&n).ok()?;
        let node = mask.index.graph.node(&id)?;
        if node.kind == crate::types::SymbolKind::Dir {
            return None;
        }
        if !files.contains(&node.file) {
            files.push(node.file.clone());
        }
    }
    Some(files.iter().filter_map(|f| mask.index.graph.node(f)).map(|f| f.span.end_byte).sum())
}

/// Tools that change files. Hidden from `tools/list` and refused by
/// `tools/call` when the mask is read-only.
pub const WRITE_TOOLS: &[&str] = &["edit", "replace_body", "add_symbol", "delete_symbol", "rename", "undo"];

/// Largest JSON-RPC batch accepted, in calls.
pub const MAX_BATCH: usize = 50;

fn open_mask(root: &Path, read_only: bool) -> Result<Mask> {
    let mut mask = Mask::open(root)?;
    if read_only {
        mask.set_read_only(true);
    }
    eprintln!(
        "codeline: mask over {} — {} symbols, {} edges{}",
        mask.root().display(),
        mask.index.graph.node_count(),
        mask.index.graph.edge_count(),
        if read_only { " (read-only)" } else { "" }
    );
    Ok(mask)
}

/// Serves MCP over stdio, one JSON-RPC message per line.
pub fn serve(root: &Path, read_only: bool) -> Result<()> {
    let mut mask = open_mask(root, read_only)?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        // Strip a leading UTF-8 BOM.
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(line) {
            Ok(msg) => dispatch(&mut mask, &msg),
            Err(e) => Some(err(&Value::Null, -32700, &format!("parse error: {e}"))),
        };
        if let Some(reply) = reply {
            let mut out = stdout.lock();
            serde_json::to_writer(&mut out, &reply)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Serves MCP over streamable HTTP on 127.0.0.1:`port`, path `/mcp`: POST
/// only, JSON in, JSON out.
///
/// `token` is required on every request as `Authorization: Bearer <token>`;
/// the caller resolves it (see `netguard::resolve_token`). It is never
/// printed here.
pub fn serve_http(root: &Path, port: u16, token: &str, read_only: bool) -> Result<()> {
    netguard::check_token(token)?;
    let mut mask = open_mask(root, read_only)?;
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
    eprintln!(
        "codeline: MCP over http://127.0.0.1:{port}/mcp (send `Authorization: Bearer <token>`),\n\
         \x20         or at the secret URL http://127.0.0.1:{port}/mcp/<token> for clients that cannot send headers"
    );

    for mut request in server.incoming_requests() {
        let path = request.url().split('?').next().unwrap_or("").to_string();
        // Two ways in: `/mcp` with `Authorization: Bearer <token>`, or the
        // secret URL `/mcp/<token>` for clients that cannot send headers
        // (ChatGPT connectors offer only OAuth or no authentication).
        let url_token = path.strip_prefix("/mcp/").map(str::to_string);
        if path != "/mcp" && url_token.is_none() {
            respond(request, 404, r#"{"error":"not found; the endpoint is /mcp"}"#, &[]);
            continue;
        }
        // The MCP spec asks servers to validate Origin (DNS rebinding).
        // Remote clients usually send none.
        if !netguard::origin_absent_or_local(&request) {
            respond(request, 403, r#"{"error":"forbidden Origin"}"#, &[]);
            continue;
        }
        if request.method() != &tiny_http::Method::Post {
            respond(request, 405, r#"{"error":"POST only"}"#, &[header("Allow", "POST")]);
            continue;
        }
        let authorized = match &url_token {
            Some(t) => netguard::ct_eq(t.as_bytes(), token.as_bytes()),
            None => netguard::bearer_ok(&request, token),
        };
        if !authorized {
            respond(request, 401, r#"{"error":"unauthorized"}"#, &[header("WWW-Authenticate", "Bearer")]);
            continue;
        }
        if !netguard::is_json(&request) {
            respond(request, 415, r#"{"error":"Content-Type must be application/json"}"#, &[]);
            continue;
        }
        let Some(body) = netguard::read_body(&mut request) else {
            respond(request, 413, r#"{"error":"body unreadable or too large"}"#, &[]);
            continue;
        };
        // One MCP session per client: the server issues an id on
        // `initialize` and the client echoes it; undo is scoped to it.
        let parsed = serde_json::from_str::<Value>(&body);
        let is_init = parsed.as_ref().map_or(false, |m| m["method"] == "initialize");
        let session = netguard::header_value(&request, "mcp-session-id")
            .filter(|s| !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or_else(|| if is_init { netguard::random_token() } else { "http".into() });
        mask.set_session(&session);
        let reply = match parsed {
            Ok(msg) => dispatch(&mut mask, &msg),
            Err(e) => Some(err(&Value::Null, -32700, &format!("parse error: {e}"))),
        };
        let sid = header("Mcp-Session-Id", &session);
        match reply {
            Some(reply) => respond(request, 200, &reply.to_string(), &[sid]),
            None => respond(request, 202, "", &[sid]), // notifications only
        }
    }
    Ok(())
}

/// Handles one JSON-RPC payload: a single message or a batch array. Returns
/// `None` when nothing needs a reply (notifications only). A batch of more
/// than `MAX_BATCH` calls is refused whole.
pub fn dispatch(mask: &mut Mask, msg: &Value) -> Option<Value> {
    match msg {
        Value::Array(batch) if batch.is_empty() => {
            Some(err(&Value::Null, -32600, "invalid request: empty batch"))
        }
        Value::Array(batch) if batch.len() > MAX_BATCH => Some(err(
            &Value::Null,
            -32600,
            &format!("invalid request: batch of {} calls; at most {MAX_BATCH} are accepted", batch.len()),
        )),
        Value::Array(batch) => {
            let replies: Vec<Value> = batch.iter().filter_map(|m| handle_message(mask, m)).collect();
            if replies.is_empty() { None } else { Some(Value::Array(replies)) }
        }
        Value::Object(_) => handle_message(mask, msg),
        _ => Some(err(&Value::Null, -32600, "invalid request")),
    }
}

fn header(k: &str, v: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).expect("static header")
}

fn respond(request: tiny_http::Request, status: u32, body: &str, extra: &[tiny_http::Header]) {
    let mut resp = tiny_http::Response::from_string(body)
        .with_status_code(tiny_http::StatusCode(status as u16))
        .with_header(header("Content-Type", "application/json"));
    for h in extra {
        resp = resp.with_header(h.clone());
    }
    let _ = request.respond(resp);
}

fn ok(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn err(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

// ---------------------------------------------------------------------------
// Tool definitions
// ---------------------------------------------------------------------------

/// The `tools/list` result. When `read_only`, the write tools
/// (`WRITE_TOOLS`) are left out.
pub fn tool_definitions(read_only: bool) -> Value {
    let all = all_tool_definitions();
    if !read_only {
        return all;
    }
    let kept: Vec<Value> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| !t["name"].as_str().map_or(false, |n| WRITE_TOOLS.contains(&n)))
        .cloned()
        .collect();
    Value::Array(kept)
}

fn all_tool_definitions() -> Value {
    // Descriptions are kept short because clients send them with every
    // request. Arguments that name a node accept an exact id or a plain or
    // qualified name (`login`, `AuthService.login`).
    let sym = json!({ "type": "string", "description": "id or name, e.g. Class.method" });
    let dry = json!({ "type": "boolean", "description": "true: write nothing, return the diff" });
    json!([
        { "name": "grep", "description": "Regex search inside code and text files. Each hit: owning node id, line, text — edit it directly.",
          "inputSchema": { "type": "object", "properties": { "pattern": { "type": "string" }, "path": { "type": "string" }, "limit": { "type": "integer" } }, "required": ["pattern"] } },
        { "name": "search", "description": "Find symbols by name or keyword. A single exact name match includes its source.",
          "inputSchema": { "type": "object", "properties": { "query": { "type": "string" }, "limit": { "type": "integer" } }, "required": ["query"] } },
        { "name": "map", "description": "Repo tree: dirs, files, top-level symbols. depth (default 1) dir levels below path.",
          "inputSchema": { "type": "object", "properties": { "path": { "type": "string" }, "depth": { "type": "integer" } } } },
        { "name": "outline", "description": "One file (#heading imports, symbols, #loose top-level code, with lines) or dir.",
          "inputSchema": { "type": "object", "properties": { "path": { "type": "string" } }, "required": ["path"] } },
        { "name": "read", "description": "Source + hash of one or more nodes (symbol, file#heading, file#loose:..., non-code file).",
          "inputSchema": { "type": "object", "properties": { "symbol": { "description": "id/name, or an array of them" } }, "required": ["symbol"] } },
        { "name": "context", "description": "A symbol's calls, callers, members, imports, inheritance (+ source if short). Edges are certain.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym }, "required": ["symbol"] } },
        { "name": "impact", "description": "Everything that transitively calls or dispatches to a symbol, with hops; says whether the answer is complete. within: path prefix.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "depth": { "type": "integer" }, "within": { "type": "string" } }, "required": ["symbol"] } },
        { "name": "edit", "description": "Replace exact text `old` (occurs once) with `new`, located by `symbol` or by `file`; or edits:[{symbol|file,old,new}] to change several places/files atomically. Syntax-checked and written — no need to re-read or compile.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "file": { "type": "string" }, "old": { "type": "string" }, "new": { "type": "string" }, "edits": { "type": "array" }, "dry_run": dry } } },
        { "name": "changes", "description": "Uncommitted (or since `base` ref) changes as changed symbols, flagged when a signature changed, plus every caller to re-check.",
          "inputSchema": { "type": "object", "properties": { "base": { "type": "string" }, "depth": { "type": "integer" } } } },
        { "name": "path", "description": "Shortest certain call chain from one symbol to another.",
          "inputSchema": { "type": "object", "properties": { "from": sym, "to": sym }, "required": ["from", "to"] } },
        { "name": "replace_body", "description": "Replace a node's whole source (as read returned it). expected_hash from read.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "new_code": { "type": "string" }, "expected_hash": { "type": "string" }, "dry_run": dry }, "required": ["symbol", "new_code", "expected_hash"] } },
        { "name": "add_symbol", "description": "Insert top-level code into a file. anchor: 'end' or 'after:<id>'.",
          "inputSchema": { "type": "object", "properties": { "file": { "type": "string" }, "code": { "type": "string" }, "anchor": { "type": "string" }, "dry_run": dry }, "required": ["file", "code"] } },
        { "name": "delete_symbol", "description": "Delete a node (with its decorators/docs). expected_hash from read.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "expected_hash": { "type": "string" }, "dry_run": dry }, "required": ["symbol", "expected_hash"] } },
        { "name": "rename", "description": "Rename a symbol plus every call site and import, all files, atomically; verifies no old name remains — no need to search again.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "new_name": { "type": "string" }, "dry_run": dry }, "required": ["symbol", "new_name"] } },
        { "name": "undo", "description": "Revert the last edit, or the last `steps` edits.",
          "inputSchema": { "type": "object", "properties": { "steps": { "type": "integer", "description": "default 1" } } } },
        { "name": "history", "description": "Recent edit transactions, newest first.", "inputSchema": { "type": "object", "properties": {} } },
        { "name": "refresh", "description": "Re-sync with disk (automatic on every call).", "inputSchema": { "type": "object", "properties": {} } }
    ])
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Executes one mask tool by name and returns its result as pretty JSON.
/// Used by the web dashboard; MCP `tools/call` goes through
/// `text::call_tool_text` instead.
pub fn call_tool(mask: &mut Mask, name: &str, args: &Value) -> Result<String> {
    if mask.is_read_only() && WRITE_TOOLS.contains(&name) {
        anyhow::bail!("`{name}` is not available: the server is read-only");
    }
    let s = |k: &str| -> Result<String> {
        args.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow::anyhow!("missing required argument `{k}`"))
    };

    match name {
        "search" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(20) as usize;
            let hits = mask.search(&s("query")?, limit)?;
            Ok(serde_json::to_string_pretty(&hits)?)
        }
        "map" => {
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(1) as u32;
            let tree = mask.map(args.get("path").and_then(Value::as_str), depth)?;
            Ok(serde_json::to_string_pretty(&json!({
                "tree": tree,
                "total_nodes": mask.index.graph.node_count(),
                "total_edges": mask.index.graph.edge_count(),
            }))?)
        }
        "outline" => Ok(serde_json::to_string_pretty(&mask.outline(&s("path")?)?)?),
        "grep" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            let (hits, total) = mask.grep(&s("pattern")?, args.get("path").and_then(Value::as_str), limit)?;
            Ok(serde_json::to_string_pretty(&json!({ "hits": hits, "total": total }))?)
        }
        "context" => Ok(serde_json::to_string_pretty(&mask.context(&s("symbol")?)?)?),
        "read" => Ok(serde_json::to_string_pretty(&mask.read(&s("symbol")?)?)?),
        "impact" => {
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(3) as u32;
            let hits = mask.impact(&s("symbol")?, depth)?;
            Ok(serde_json::to_string_pretty(&hits)?)
        }
        "replace_body" => {
            let receipt = mask.replace_body(&s("symbol")?, &s("new_code")?, &s("expected_hash")?)?;
            Ok(serde_json::to_string_pretty(&receipt)?)
        }
        "add_symbol" => {
            let anchor = args
                .get("anchor")
                .and_then(Value::as_str)
                .unwrap_or("end")
                .to_string();
            let receipt = mask.add_symbol(&s("file")?, &s("code")?, &anchor)?;
            Ok(serde_json::to_string_pretty(&receipt)?)
        }
        "edit" => {
            let receipt = mask.edit(
                &s("symbol")?,
                &s("old")?,
                &s("new")?,
                args.get("expected_hash").and_then(Value::as_str),
            )?;
            Ok(serde_json::to_string_pretty(&receipt)?)
        }
        "delete_symbol" => {
            let receipt = mask.delete_symbol(&s("symbol")?, &s("expected_hash")?)?;
            Ok(serde_json::to_string_pretty(&receipt)?)
        }
        "rename" => {
            let receipt = mask.rename(&s("symbol")?, &s("new_name")?)?;
            Ok(serde_json::to_string_pretty(&receipt)?)
        }
        "undo" => {
            let steps = args.get("steps").and_then(Value::as_u64).unwrap_or(1).max(1) as usize;
            let restored = mask.undo_steps(steps)?;
            Ok(serde_json::to_string_pretty(&json!({ "restored_files": restored }))?)
        }
        "history" => {
            let entries: Vec<Value> = mask
                .history(20)
                .into_iter()
                .map(|(seq, time, label, state, files)| json!({ "seq": seq, "time": time, "label": label, "state": state, "files": files }))
                .collect();
            Ok(serde_json::to_string_pretty(&entries)?)
        }
        "refresh" => {
            let (changed, deleted) = mask.sync()?;
            Ok(serde_json::to_string_pretty(&json!({
                "changed_files": changed,
                "deleted_files": deleted,
                "symbols": mask.index.graph.node_count(),
                "edges": mask.index.graph.edge_count(),
            }))?)
        }
        other => anyhow::bail!("unknown tool `{other}`"),
    }
}
