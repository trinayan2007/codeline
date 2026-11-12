//! MCP server — the door through which any AI (Claude, ChatGPT, Cursor,
//! anything MCP) sees and edits the codebase through the mask.
//!
//! Two transports, one dispatch:
//!   * **stdio** — newline-delimited JSON-RPC; what Claude Desktop, Claude
//!     Code, and Cursor launch locally.
//!   * **streamable HTTP** — a single POST endpoint returning
//!     `application/json`; what ChatGPT's custom connectors require (expose it
//!     with a cloudflared/ngrok tunnel). Optional bearer-token auth.
//!
//! Hand-rolled JSON-RPC 2.0 on purpose: it's a few dozen lines with serde,
//! no SDK dependency, no version churn, still one binary.
//!
//! Protocol notes:
//!   * stdout carries ONLY protocol messages; all logging goes to stderr.
//!   * Notifications (no `id`) get no response (HTTP: 202 Accepted).
//!   * We advertise only `tools`; `resources/list` and `prompts/list` are
//!     answered with empty lists because some clients probe them anyway.

use std::io::{BufRead, Write};
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

use crate::mask::Mask;

/// Handle one JSON-RPC message. `None` = notification, no reply owed.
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
            match call_tool(mask, name, &args) {
                Ok(text) => ok(&id, json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                })),
                Err(e) => ok(&id, json!({
                    "content": [{ "type": "text", "text": format!("error: {e}") }],
                    "isError": true
                })),
            }
        }
        other => err(&id, -32601, &format!("method not found: {other}")),
    };
    Some(reply)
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

/// stdio transport: what local MCP clients launch.
pub fn serve(root: &Path) -> Result<()> {
    let mut mask = open_mask(root)?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        // Tolerate a UTF-8 BOM from less careful clients/shells.
        let line = line.trim_start_matches('\u{feff}');
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("sharingan: bad JSON on stdin: {e}");
                continue;
            }
        };
        if let Some(reply) = handle_message(&mut mask, &msg) {
            let mut out = stdout.lock();
            serde_json::to_writer(&mut out, &reply)?;
            out.write_all(b"\n")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// Streamable-HTTP transport: one POST endpoint, JSON in, JSON out. This is
/// what ChatGPT custom connectors speak — put a tunnel in front and paste the
/// URL into ChatGPT's developer-mode connector settings.
pub fn serve_http(root: &Path, port: u16, token: Option<String>) -> Result<()> {
    let mut mask = open_mask(root)?;
    let server = tiny_http::Server::http(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
    eprintln!("sharingan: MCP over http://127.0.0.1:{port}/mcp (auth: {})",
        if token.is_some() { "bearer token" } else { "none — tunnel with care" });

    for mut request in server.incoming_requests() {
        let cors = [
            header("Access-Control-Allow-Origin", "*"),
            header("Access-Control-Allow-Methods", "POST, OPTIONS"),
            header("Access-Control-Allow-Headers", "Content-Type, Authorization, Mcp-Session-Id, MCP-Protocol-Version"),
        ];

        // Browser preflight.
        if request.method() == &tiny_http::Method::Options {
            respond(request, 204, "", &cors);
            continue;
        }
        if request.method() != &tiny_http::Method::Post {
            respond(request, 405, r#"{"error":"POST only"}"#, &cors);
            continue;
        }
        // Bearer auth, when configured.
        if let Some(expected) = &token {
            let authed = request.headers().iter().any(|h| {
                h.field.as_str().as_str().eq_ignore_ascii_case("authorization")
                    && h.value.as_str().trim() == format!("Bearer {expected}")
            });
            if !authed {
                respond(request, 401, r#"{"error":"unauthorized"}"#, &cors);
                continue;
            }
        }

        let mut body = String::new();
        if request.as_reader().read_to_string(&mut body).is_err() {
            respond(request, 400, r#"{"error":"unreadable body"}"#, &cors);
            continue;
        }
        let msg: Value = match serde_json::from_str(&body) {
            Ok(v) => v,
            Err(e) => {
                respond(request, 400, &format!(r#"{{"error":"bad JSON: {e}"}}"#), &cors);
                continue;
            }
        };
        match handle_message(&mut mask, &msg) {
            Some(reply) => respond(request, 200, &reply.to_string(), &cors),
            None => respond(request, 202, "", &cors), // notification
        }
    }
    Ok(())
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
// Tool definitions — written FOR the model: when to use what, and how the
// read → hash → edit loop works. These descriptions are the product.
// ---------------------------------------------------------------------------

fn tool_definitions() -> Value {
    json!([
        {
            "name": "search",
            "description": "Find symbols (functions, classes, methods) by name or keyword. \
                Returns ids you use with every other tool. Start here when you don't have an exact id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Name or keyword, e.g. 'login' or 'AuthService'" },
                    "limit": { "type": "integer", "description": "Max results (default 20)" }
                },
                "required": ["query"]
            }
        },
        {
            "name": "map",
            "description": "Repo overview: every indexed file with its symbol count and top-level symbols. \
                Use once at the start of a task to orient yourself instead of listing directories.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "context",
            "description": "360° view of one symbol: signature, location, and every relationship — \
                what it calls, what calls it, what it contains, inheritance and overrides. Every relationship \
                listed is certain, not a guess — ambiguous ones are simply not in the graph. \
                Use this BEFORE editing to understand a symbol's place. Cheaper than reading whole files.",
            "inputSchema": {
                "type": "object",
                "properties": { "symbol": { "type": "string", "description": "Exact symbol id from search" } },
                "required": ["symbol"]
            }
        },
        {
            "name": "read",
            "description": "Read one symbol's source code plus its content_hash. \
                The hash is your edit handle: replace_body and delete_symbol require it, proving you saw \
                the current version. Read the symbol, not the file — it's 10-50x fewer tokens.",
            "inputSchema": {
                "type": "object",
                "properties": { "symbol": { "type": "string" } },
                "required": ["symbol"]
            }
        },
        {
            "name": "impact",
            "description": "Blast radius: everything that may be affected if this symbol changes, with \
                depth (hops away). Traverses calls AND override/dispatch relationships. Use before risky \
                edits and after editing shared code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "depth": { "type": "integer", "description": "Max hops (default 3)" }
                },
                "required": ["symbol"]
            }
        },
        {
            "name": "replace_body",
            "description": "Replace one symbol's entire source with new code. The ONLY way to edit existing code. \
                Requires expected_hash from a fresh read — if the code changed since, the edit is rejected with \
                the current body (re-read, merge, retry). Keep the same indentation style as the code you read. \
                Returns the new hash plus the blast radius of your change. \
                Do NOT rename the symbol this way — use rename, which rewrites callers too.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "new_code": { "type": "string", "description": "Complete replacement, from the def/fn/class keyword through the last line" },
                    "expected_hash": { "type": "string", "description": "content_hash from your latest read of this symbol" }
                },
                "required": ["symbol", "new_code", "expected_hash"]
            }
        },
        {
            "name": "add_symbol",
            "description": "Insert a new top-level function/class into a file (created if missing). \
                anchor: 'end' (default) or 'after:<symbol_id>'. Returns the new symbol's id.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "Repo-relative path, forward slashes" },
                    "code": { "type": "string" },
                    "anchor": { "type": "string", "description": "'end' or 'after:<symbol_id>'" }
                },
                "required": ["file", "code"]
            }
        },
        {
            "name": "delete_symbol",
            "description": "Delete a symbol entirely. Requires expected_hash from a fresh read. \
                The receipt lists everything that still referenced it — fix those or expect breakage.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "expected_hash": { "type": "string" }
                },
                "required": ["symbol", "expected_hash"]
            }
        },
        {
            "name": "rename",
            "description": "Rename a symbol EVERYWHERE: its definition, every call site that resolves to it \
                with certainty, and import statements — across all files, atomically. A call site too \
                ambiguous to resolve was never linked to this symbol in the first place, so it's left alone. \
                Always prefer this over editing names via replace_body.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "symbol": { "type": "string" },
                    "new_name": { "type": "string" }
                },
                "required": ["symbol", "new_name"]
            }
        },
        {
            "name": "undo",
            "description": "Revert the files touched by the LAST mask edit (replace_body / add_symbol / \
                delete_symbol / rename). One level deep. Use when a change was wrong.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "refresh",
            "description": "Force re-sync of the index with the filesystem. Rarely needed — every tool \
                auto-syncs — but useful after large external changes like a git pull.",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// Execute one mask tool by name. Public because the web dashboard's JSON-RPC
/// endpoint dispatches through the same tool surface.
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
            mask.sync()?;
            let mut files: std::collections::BTreeMap<String, Vec<String>> = Default::default();
            for n in mask.index.graph.nodes() {
                // Top-level symbols only: their id has exactly one scope segment.
                if !n.id.split('#').nth(1).unwrap_or("").contains('/') {
                    files.entry(n.file.clone()).or_default().push(n.name.clone());
                }
            }
            for v in files.values_mut() {
                v.sort();
                v.truncate(12);
            }
            Ok(serde_json::to_string_pretty(&json!({
                "files": files,
                "total_symbols": mask.index.graph.node_count(),
                "total_edges": mask.index.graph.edge_count(),
            }))?)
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
