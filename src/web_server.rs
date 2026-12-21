//! Web UI server over tiny_http: serves static files from `dashboard/dist`
//! and handles JSON-RPC requests on `/api`.
//!
//! The server can start without an open codebase; the `web/open` call opens
//! a directory at runtime and replaces the active mask. Only the directory
//! given on the command line and its subdirectories can be opened.
//!
//! Because it can read and edit the opened directory:
//!   * it binds 127.0.0.1 and rejects a non-local Host (DNS rebinding);
//!   * a token is generated per run. Every `/api` request must send it as
//!     `X-Codeline-Token`. The page gets it injected into `index.html`, which
//!     is only served with the token in the URL (`/?token=...`, printed at
//!     startup), so another local process cannot fetch it from the page;
//!   * the only Origin accepted (and the only one named in CORS headers) is
//!     the dashboard's own, `http://localhost:<port>` or
//!     `http://127.0.0.1:<port>`;
//!   * it accepts only JSON bodies, and serves static files only from inside
//!     `dashboard/dist`.

use std::fs;
use std::path::{Path, PathBuf};
use tiny_http::{Server, Response, Header, Method};
use serde_json::{json, Value};
use anyhow::Result;

use crate::mask::Mask;
use crate::mcp::call_tool;
use crate::netguard;

/// Header carrying the per-run token on `/api` requests.
pub const TOKEN_HEADER: &str = "X-Codeline-Token";

/// Runs the web UI server on 127.0.0.1:`port`. `root` bounds what `web/open`
/// may open; if it is not `.`, it is also opened at startup. With
/// `read_only`, every opened mask refuses writes.
pub fn serve(root: &Path, port: u16, read_only: bool) -> Result<()> {
  let base = root
    .canonicalize()
    .map_err(|e| anyhow::anyhow!("cannot open {}: {e}", root.display()))?;
  if !base.is_dir() {
    anyhow::bail!("{} is not a directory", base.display());
  }
  let addr = format!("127.0.0.1:{}", port);
  let server = Server::http(&addr).map_err(|e| anyhow::anyhow!("Failed to start server: {}", e))?;
  let token = netguard::random_token();
  let own_origins = [format!("http://localhost:{port}"), format!("http://127.0.0.1:{port}")];

  let open_mask = |dir: &Path| -> Result<Mask> {
    let mut m = Mask::open(dir)?;
    if read_only {
      m.set_read_only(true);
    }
    Ok(m)
  };

  // No mask when `root` is `.`; the UI opens one with web/open.
  let initial_root = if root.to_str().map(|s| s == ".").unwrap_or(false) {
    None
  } else {
    Some(open_mask(&base)?)
  };
  let mut mask_opt: Option<Mask> = initial_root;
  // Locate dashboard/dist from the executable's directory so serve-web works
  // from any cwd.
  let exe_dir: PathBuf = std::env::current_exe()
    .ok()
    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    .unwrap_or_else(|| PathBuf::from("."));
  let dist_root = find_dist_root(&exe_dir);
  let dist_canon = dist_root.canonicalize().unwrap_or_else(|_| dist_root.clone());

  eprintln!(
    "Codeline Web UI on http://localhost:{port}/ serving {}{}",
    base.display(),
    if read_only { " (read-only)" } else { "" }
  );
  eprintln!("Open this URL in your browser (it carries this run's access token):");
  eprintln!("  {}", dashboard_url(port, &token));

  for mut request in server.incoming_requests() {
    let url = request.url().to_string();
    let method = request.method().clone();
    let path_part = url.split('?').next().unwrap_or("/").to_string();

    // Reject a non-local Host, and any Origin but the dashboard's own.
    let host_ok = netguard::header_value(&request, "host").map_or(false, |h| netguard::is_local_host(&h));
    let origin = netguard::header_value(&request, "origin");
    let origin_ok = origin.as_deref().map_or(true, |o| is_own_origin(o, &own_origins));
    if !host_ok || !origin_ok {
      let _ = request.respond(Response::from_string("forbidden: non-local Host or foreign Origin").with_status_code(403));
      continue;
    }

    // CORS preflight. Same-origin requests never need one; answer without
    // granting anything beyond the dashboard's own origin.
    if method == Method::Options {
      let mut response = Response::empty(204);
      add_cors_headers(&mut response, origin.as_deref());
      let _ = request.respond(response);
      continue;
    }

    // JSON-RPC API.
    if path_part == "/api" {
      let given = netguard::header_value(&request, TOKEN_HEADER).unwrap_or_default();
      if !netguard::ct_eq(given.trim().as_bytes(), token.as_bytes()) {
        let response = Response::from_string(r#"{"error":"missing or wrong X-Codeline-Token"}"#)
          .with_status_code(401)
          .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
        let _ = request.respond(response);
        continue;
      }
      if method != Method::Post {
        let _ = request.respond(Response::from_string("POST only").with_status_code(405));
        continue;
      }
      if !netguard::is_json(&request) {
        let _ = respond_error(request, -32600, "Content-Type must be application/json");
        continue;
      }
      let Some(body) = netguard::read_body(&mut request) else {
        let _ = respond_error(request, -32700, "Parse error: body unreadable or too large");
        continue;
      };

      let payload: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
          let _ = respond_error(request, -32700, &format!("Invalid JSON: {}", e));
          continue;
        }
      };

      let id = payload.get("id").cloned().unwrap_or(Value::Null);
      let method_name = payload.get("method").and_then(Value::as_str).unwrap_or("");
      let params = payload.get("params").cloned().unwrap_or(Value::Null);

      // web/open: open a codebase, or report whether one is open.
      if method_name == "web/open" {
        let path_str = params.get("path").and_then(Value::as_str).unwrap_or("");
        if path_str.is_empty() {
          // No path: return current status only.
          let response_val = json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "open": mask_opt.is_some(), "root": base.to_string_lossy() }
          });
          send_json(request, &response_val);
          continue;
        }
        let new_root = match confine(&base, path_str) {
          Ok(p) => p,
          Err(e) => {
            let response_val = json!({
              "jsonrpc": "2.0",
              "id": id,
              "error": { "code": -32602, "message": format!("Cannot open path: {e}") }
            });
            send_json(request, &response_val);
            continue;
          }
        };
        eprintln!("codeline web: opening codebase at {}", new_root.display());
        match open_mask(&new_root) {
          Ok(new_mask) => {
            let sym_count = new_mask.index.graph.node_count();
            let edge_count = new_mask.index.graph.edge_count();
            mask_opt = Some(new_mask);
            eprintln!("codeline web: indexed {} symbols, {} edges", sym_count, edge_count);
            let response_val = json!({
              "jsonrpc": "2.0",
              "id": id,
              "result": {
                "ok": true,
                "path": new_root.to_string_lossy(),
                "symbols": sym_count,
                "edges": edge_count
              }
            });
            send_json(request, &response_val);
          }
          Err(e) => {
            eprintln!("codeline web: failed to open {}: {}", path_str, e);
            let response_val = json!({
              "jsonrpc": "2.0",
              "id": id,
              "error": { "code": -32603, "message": format!("Cannot open path: {}", e) }
            });
            send_json(request, &response_val);
          }
        }
        continue;
      }

      let response_val = match &mut mask_opt {
        None => {
          json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32001, "message": "No codebase open. Call web/open first." }
          })
        }
        Some(mask) => match method_name {
          "web/state" => {
            if let Err(e) = mask.sync() {
              json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": format!("Sync failed: {}", e) } })
            } else {
              let g = &mask.index.graph;
              // Structural parent of every node, from CONTAINS edges.
              let mut parent_of: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
              for e in g.edges() {
                if e.kind == crate::types::EdgeKind::Contains {
                  parent_of.insert(e.to.as_str(), e.from.as_str());
                }
              }

              // Skeleton: every dir and file, with its parent dir (null at the root).
              let skeleton: Vec<Value> = g.nodes().filter(|n| n.kind.is_skeleton()).map(|n| {
                json!({
                  "id": n.id.clone(),
                  "name": n.name.clone(),
                  "kind": format!("{:?}", n.kind),
                  "lang": n.lang,
                  "signature": n.signature.clone(),
                  "parent": parent_of.get(n.id.as_str()).copied(),
                })
              }).collect();

              // Code nodes grouped by file (heading, symbols, loose regions),
              // each with its parent code node. Nodes whose parent is the File
              // node get a null parent.
              let mut files_map: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
              for n in g.nodes().filter(|n| !n.kind.is_skeleton()) {
                let parent = parent_of
                  .get(n.id.as_str())
                  .filter(|p| g.node(p).map_or(false, |pn| !pn.kind.is_skeleton()))
                  .map(|p| p.to_string());
                files_map.entry(n.file.clone()).or_default().push(json!({
                  "id": n.id.clone(),
                  "name": n.name.clone(),
                  "kind": format!("{:?}", n.kind),
                  "file": n.file.clone(),
                  "parent": parent,
                  "line": n.span.start_line,
                  "signature": n.signature.clone(),
                }));
              }

              // Graph view: code nodes and the edges between them; Dir and
              // File nodes are excluded.
              let nodes_list: Vec<Value> = g.nodes().filter(|n| !n.kind.is_skeleton()).map(|n| {
                json!({
                  "id": n.id.clone(),
                  "name": n.name.clone(),
                  "kind": format!("{:?}", n.kind),
                  "file": n.file.clone(),
                })
              }).collect();
              let shown = |id: &str| g.node(id).map_or(false, |n| !n.kind.is_skeleton());
              let edges_list: Vec<Value> = g.edges().filter(|e| shown(&e.from) && shown(&e.to)).map(|e| {
                json!({
                  "from": e.from.clone(),
                  "to": e.to.clone(),
                  "kind": format!("{:?}", e.kind),
                })
              }).collect();

              let undo_val = mask.undo_available() && !mask.is_read_only();

              json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                  "files": files_map,
                  "skeleton": skeleton,
                  "nodes": nodes_list,
                  "edges": edges_list,
                  "undo_available": undo_val,
                  "read_only": mask.is_read_only()
                }
              })
            }
          }
          other_tool => {
            match call_tool(mask, other_tool, &params) {
              Ok(result_str) => {
                json!({
                  "jsonrpc": "2.0",
                  "id": id,
                  "result": result_str
                })
              }
              Err(e) => {
                json!({
                  "jsonrpc": "2.0",
                  "id": id,
                  "error": { "code": -32603, "message": format!("Tool execution failed: {}", e) }
                })
              }
            }
          }
        }
      };

      send_json(request, &response_val);
      continue;
    }

    // Static files: GET only.
    if method != Method::Get && method != Method::Head {
      let _ = request.respond(Response::from_string("method not allowed").with_status_code(405));
      continue;
    }
    let mut file_path = dist_root.clone();

    // Strip the query string and leading slashes.
    let clean_url = path_part.trim_start_matches('/');
    if clean_url.is_empty() || clean_url == "index.html" {
      file_path.push("index.html");
    } else {
      file_path.push(clean_url);
    }

    // Never serve anything outside dist (`..`, absolute paths, symlinks out).
    let inside = file_path.canonicalize().map_or(false, |p| p.starts_with(&dist_canon));
    // Missing files, directories, and paths outside dist get index.html
    // (SPA routing).
    if !inside || file_path.is_dir() {
      file_path = dist_root.join("index.html");
    }
    let is_index = file_path.file_name().map_or(false, |n| n == "index.html");

    if !file_path.exists() {
      let body = "Codeline UI Static Assets Missing.\n\n\
                  Please run the following commands in the dashboard directory to compile the UI:\n\
                  cd dashboard\n\
                  npm install\n\
                  npm run build\n\n\
                  For development, run 'npm run dev' and call API on this port.";
      let response = Response::from_string(body)
        .with_status_code(404)
        .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/plain; charset=utf-8"[..]).unwrap());
      let _ = request.respond(response);
      continue;
    }

    // index.html carries the token, so it is served only to a request that
    // already has it in the URL (the link printed at startup).
    if is_index {
      if !query_token_ok(&url, &token) {
        let body = "Codeline dashboard: open the URL printed in the terminal where \
                    `codeline serve-web` is running (it ends in ?token=...).";
        let response = Response::from_string(body)
          .with_status_code(401)
          .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/plain; charset=utf-8"[..]).unwrap());
        let _ = request.respond(response);
        continue;
      }
      match fs::read_to_string(&file_path) {
        Ok(html) => {
          let response = Response::from_string(inject_token(&html, &token))
            .with_status_code(200)
            .with_header(Header::from_bytes(&b"Content-Type"[..], &b"text/html; charset=utf-8"[..]).unwrap())
            .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).unwrap())
            .with_header(Header::from_bytes(&b"Referrer-Policy"[..], &b"no-referrer"[..]).unwrap());
          let _ = request.respond(response);
        }
        Err(_) => {
          let _ = request.respond(Response::from_string("Internal server error reading index.html.").with_status_code(500));
        }
      }
      continue;
    }

    let mime_type = get_mime_type(&file_path);
    if let Ok(file_bytes) = fs::read(&file_path) {
      let response = Response::from_data(file_bytes)
        .with_status_code(200)
        .with_header(Header::from_bytes(&b"Content-Type"[..], mime_type.as_bytes()).unwrap());
      let _ = request.respond(response);
    } else {
      let response = Response::from_string("Internal server error reading static asset.")
        .with_status_code(500);
      let _ = request.respond(response);
    }
  }

  Ok(())
}

/// The URL to open: the dashboard with this run's token in the query.
fn dashboard_url(port: u16, token: &str) -> String {
  format!("http://localhost:{port}/?token={token}")
}

/// True if `origin` is exactly one of the dashboard's own origins.
fn is_own_origin(origin: &str, own: &[String]) -> bool {
  let o = origin.trim().trim_end_matches('/').to_ascii_lowercase();
  own.iter().any(|x| *x == o)
}

/// True if the URL's query has `token=<token>`.
fn query_token_ok(url: &str, token: &str) -> bool {
  let Some((_, query)) = url.split_once('?') else { return false };
  query
    .split('&')
    .filter_map(|kv| kv.split_once('='))
    .any(|(k, v)| k == "token" && netguard::ct_eq(v.as_bytes(), token.as_bytes()))
}

/// Inserts the token into `html` as `<meta name="codeline-token">` (read by
/// the dashboard and sent as `X-Codeline-Token`), plus a no-referrer policy
/// so the token in the page URL is not sent to other sites. The token is
/// hex, so it needs no escaping.
pub fn inject_token(html: &str, token: &str) -> String {
  let tag = format!(
    "<meta name=\"codeline-token\" content=\"{token}\" />\n    <meta name=\"referrer\" content=\"no-referrer\" />\n  "
  );
  match html.find("</head>") {
    Some(i) => format!("{}{}{}", &html[..i], tag, &html[i..]),
    None => format!("{tag}{html}"),
  }
}

/// Resolves `requested` (absolute, or relative to `base`) and returns it if
/// it is `base` or a directory inside it, after following symlinks.
pub fn confine(base: &Path, requested: &str) -> Result<PathBuf> {
  let p = Path::new(requested.trim());
  let joined = if p.is_absolute() { p.to_path_buf() } else { base.join(p) };
  let canon = joined
    .canonicalize()
    .map_err(|e| anyhow::anyhow!("{}: {e}", joined.display()))?;
  if !canon.starts_with(base) {
    anyhow::bail!(
      "{} is outside {}; restart serve-web with that directory to open it",
      canon.display(),
      base.display()
    );
  }
  if !canon.is_dir() {
    anyhow::bail!("{} is not a directory", canon.display());
  }
  // A hidden directory such as `.git` or `.codeline` is never a project
  // root: opening it would bypass the mask's write policy for its contents.
  if let Ok(rel) = canon.strip_prefix(base) {
    if rel.components().any(|c| c.as_os_str().to_string_lossy().starts_with('.')) {
      anyhow::bail!("{} is a hidden directory and cannot be opened as a project", canon.display());
    }
  }
  Ok(canon)
}

/// Searches `exe_dir` and up to 7 ancestors for `dashboard/dist`. Falls back
/// to `dashboard/dist` under the current working directory.
fn find_dist_root(exe_dir: &Path) -> PathBuf {
  let mut dir = exe_dir.to_path_buf();
  for _ in 0..8 {
    if dir.join("dashboard").join("dist").exists() {
      return dir.join("dashboard").join("dist");
    }
    if let Some(parent) = dir.parent() {
      dir = parent.to_path_buf();
    } else {
      break;
    }
  }
  std::env::current_dir()
    .unwrap_or_else(|_| PathBuf::from("."))
    .join("dashboard")
    .join("dist")
}

/// Sends `val` as a 200 application/json response with CORS headers.
fn send_json(request: tiny_http::Request, val: &Value) {
  let resp_bytes = serde_json::to_vec(val).unwrap_or_default();
  let origin = netguard::header_value(&request, "origin");
  let mut response = Response::from_data(resp_bytes)
    .with_status_code(200)
    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
  add_cors_headers(&mut response, origin.as_deref());
  let _ = request.respond(response);
}

/// Names the request's Origin in CORS headers. Requests reach this point
/// only when the Origin is absent or the dashboard's own (checked in
/// `serve`), so no other origin is ever allowed; never `*`.
fn add_cors_headers<R: std::io::Read>(response: &mut Response<R>, origin: Option<&str>) {
  if let Some(o) = origin {
    if let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], o.as_bytes()) {
      response.add_header(h);
    }
    response.add_header(Header::from_bytes(&b"Vary"[..], &b"Origin"[..]).unwrap());
  }
  response.add_header(Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"POST, GET, OPTIONS"[..]).unwrap());
  response.add_header(Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"Content-Type, X-Codeline-Token"[..]).unwrap());
}

fn respond_error(request: tiny_http::Request, code: i64, message: &str) -> std::io::Result<()> {
  let err_val = json!({
    "jsonrpc": "2.0",
    "id": null,
    "error": { "code": code, "message": message }
  });
  let resp_bytes = serde_json::to_vec(&err_val).unwrap_or_default();
  let mut response = Response::from_data(resp_bytes)
    .with_status_code(200)
    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
  let origin = netguard::header_value(&request, "origin");
  add_cors_headers(&mut response, origin.as_deref());
  request.respond(response)
}

fn get_mime_type(path: &Path) -> String {
  let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_lowercase();
  match ext.as_str() {
    "html" => "text/html; charset=utf-8".to_string(),
    "css" => "text/css; charset=utf-8".to_string(),
    "js" | "mjs" => "application/javascript; charset=utf-8".to_string(),
    "json" => "application/json; charset=utf-8".to_string(),
    "png" => "image/png".to_string(),
    "jpg" | "jpeg" => "image/jpeg".to_string(),
    "gif" => "image/gif".to_string(),
    "svg" => "image/svg+xml; charset=utf-8".to_string(),
    "ico" => "image/x-icon".to_string(),
    "woff2" => "font/woff2".to_string(),
    "woff" => "font/woff".to_string(),
    _ => "application/octet-stream".to_string(),
  }
}
