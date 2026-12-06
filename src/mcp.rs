//! MCP server: exposes the mask's read and edit tools over JSON-RPC 2.0.
//!
//! Transports, sharing one dispatch:
//!   * stdio: newline-delimited JSON-RPC.
//!   * streamable HTTP: a single POST endpoint on 127.0.0.1 returning
//!     `application/json`, with required bearer-token auth.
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
                "serverInfo": { "name": "sharingan", "version": env!("CARGO_PKG_VERSION") }
            }))
        }
        "ping" => ok(&id, json!({})),
        "tools/list" => ok(&id, json!({ "tools": tool_definitions() })),
        "resources/list" => ok(&id, json!({ "resources": [] })),
        "prompts/list" => ok(&id, json!({ "prompts": [] })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let started = std::time::Instant::now();
            let result = crate::text::call_tool_text(mask, name, &args);
            let (text, is_error) = match result {
                Ok(text) => (text, false),
                Err(e) => (format!("error: {e}"), true),
            };
            // For code-reading calls, also record the size of the files the
            // returned nodes belong to; `sharingan stats` reports both.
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

fn open_mask(root: &Path) -> Result<Mask> {
    let mask = Mask::open(root)?;
    eprintln!(
        "sharingan: mask over {} — {} symbols, {} edges",
        mask.root().display(),
        mask.index.graph.node_count(),
        mask.index.graph.edge_count()
    );
    Ok(mask)
}

/// Serves MCP over stdio, one JSON-RPC message per line.
pub fn serve(root: &Path) -> Result<()> {
    let mut mask = open_mask(root)?;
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

/// Serves MCP over streamable HTTP on 127.0.0.1:`port`: POST only, JSON in,
/// JSON out.
///
/// A bearer token is always required because the tools can edit files.
/// If `token` is `None` or blank, a random one is generated and printed to
/// stderr.
pub fn serve_http(root: &Path, port: u16, token: Option<String>) -> Result<()> {
    let mut mask = open_mask(root)?;
    let token = token.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| {
        let t = netguard::random_token();
        eprintln!("sharingan: no --token given; generated one for this run:\n  {t}");
        t
    });
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
    eprintln!("sharingan: MCP over http://127.0.0.1:{port}/mcp (send `Authorization: Bearer <token>`)");

    for mut request in server.incoming_requests() {
        if request.method() != &tiny_http::Method::Post {
            respond(request, 405, r#"{"error":"POST only"}"#, &[]);
            continue;
        }
        if !netguard::bearer_ok(&request, &token) {
            respond(request, 401, r#"{"error":"unauthorized"}"#, &[]);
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
        let reply = match serde_json::from_str::<Value>(&body) {
            Ok(msg) => dispatch(&mut mask, &msg),
            Err(e) => Some(err(&Value::Null, -32700, &format!("parse error: {e}"))),
        };
        match reply {
            Some(reply) => respond(request, 200, &reply.to_string(), &[]),
            None => respond(request, 202, "", &[]), // notifications only
        }
    }
    Ok(())
}

/// Handles one JSON-RPC payload: a single message or a batch array. Returns
/// `None` when nothing needs a reply (notifications only).
fn dispatch(mask: &mut Mask, msg: &Value) -> Option<Value> {
    match msg {
        Value::Array(batch) if batch.is_empty() => {
            Some(err(&Value::Null, -32600, "invalid request: empty batch"))
        }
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

fn tool_definitions() -> Value {
    // Descriptions are kept short because clients send them with every
    // request. Arguments that name a node accept an exact id or a plain or
    // qualified name (`login`, `AuthService.login`).
    let sym = json!({ "type": "string", "description": "id or name, e.g. Class.method" });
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
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "file": { "type": "string" }, "old": { "type": "string" }, "new": { "type": "string" }, "edits": { "type": "array" } } } },
        { "name": "changes", "description": "Uncommitted (or since `base` ref) changes as changed symbols, flagged when a signature changed, plus every caller to re-check.",
          "inputSchema": { "type": "object", "properties": { "base": { "type": "string" }, "depth": { "type": "integer" } } } },
        { "name": "path", "description": "Shortest certain call chain from one symbol to another.",
          "inputSchema": { "type": "object", "properties": { "from": sym, "to": sym }, "required": ["from", "to"] } },
        { "name": "replace_body", "description": "Replace a node's whole source (as read returned it). expected_hash from read.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "new_code": { "type": "string" }, "expected_hash": { "type": "string" } }, "required": ["symbol", "new_code", "expected_hash"] } },
        { "name": "add_symbol", "description": "Insert top-level code into a file. anchor: 'end' or 'after:<id>'.",
          "inputSchema": { "type": "object", "properties": { "file": { "type": "string" }, "code": { "type": "string" }, "anchor": { "type": "string" } }, "required": ["file", "code"] } },
        { "name": "delete_symbol", "description": "Delete a node (with its decorators/docs). expected_hash from read.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "expected_hash": { "type": "string" } }, "required": ["symbol", "expected_hash"] } },
        { "name": "rename", "description": "Rename a symbol plus every call site and import, all files, atomically; verifies no old name remains — no need to search again.",
          "inputSchema": { "type": "object", "properties": { "symbol": sym, "new_name": { "type": "string" } }, "required": ["symbol", "new_name"] } },
        { "name": "undo", "description": "Revert the last edit.", "inputSchema": { "type": "object", "properties": {} } },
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
            let restored = mask.undo()?;
            Ok(serde_json::to_string_pretty(&json!({ "restored_files": restored }))?)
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
