//! Web UI server over tiny_http: serves static files from `dashboard/dist`
//! and handles JSON-RPC requests on `/api`.
//!
//! The server can start without an open codebase; the `web/open` call opens
//! a local directory at runtime and replaces the active mask.
//!
//! Because it can read and edit any opened directory, it binds 127.0.0.1,
//! rejects requests whose Host or Origin is not local (DNS rebinding,
//! cross-site POSTs), accepts only JSON bodies, and serves static files only
//! from inside `dashboard/dist`.

use std::fs;
use std::path::{Path, PathBuf};
use tiny_http::{Server, Response, Header, Method};
use serde_json::{json, Value};
use anyhow::Result;

use crate::mask::Mask;
use crate::mcp::call_tool;
use crate::netguard;

/// Runs the web UI server on 127.0.0.1:`port`. If `root` is not `.`, that
/// directory is opened at startup.
pub fn serve(root: &Path, port: u16) -> Result<()> {
  let addr = format!("127.0.0.1:{}", port);
  let server = Server::http(&addr).map_err(|e| anyhow::anyhow!("Failed to start server: {}", e))?;

  // No mask when `root` is `.`; the UI opens one with web/open.
  let initial_root = if root.to_str().map(|s| s == ".").unwrap_or(false) {
    None
  } else {
    Some(Mask::open(root)?)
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

  eprintln!("Sharingan Web UI Server running on http://localhost:{}...", port);
  eprintln!("Open the URL in your browser, then choose a local codebase to index.");

  for mut request in server.incoming_requests() {
    let url = request.url().to_string();
    let method = request.method().clone();

    // Reject non-local Host or Origin.
    if !netguard::is_local_request(&request) {
      let _ = request.respond(Response::from_string("forbidden: non-local Host or Origin").with_status_code(403));
      continue;
    }

    // CORS preflight (origin already verified local above).
    if method == Method::Options {
      let mut response = Response::empty(204);
      add_cors_headers(&mut response, netguard::header_value(&request, "origin").as_deref());
      let _ = request.respond(response);
      continue;
    }

    // JSON-RPC API.
    if url == "/api" && method == Method::Post {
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
            "result": { "open": mask_opt.is_some() }
          });
          send_json(request, &response_val);
          continue;
        }
        let new_root = PathBuf::from(path_str);
        eprintln!("sharingan web: opening codebase at {}", new_root.display());
        match Mask::open(&new_root) {
          Ok(new_mask) => {
            let sym_count = new_mask.index.graph.node_count();
            let edge_count = new_mask.index.graph.edge_count();
            mask_opt = Some(new_mask);
            eprintln!("sharingan web: indexed {} symbols, {} edges", sym_count, edge_count);
            let response_val = json!({
              "jsonrpc": "2.0",
              "id": id,
              "result": {
                "ok": true,
                "path": path_str,
                "symbols": sym_count,
                "edges": edge_count
              }
            });
            send_json(request, &response_val);
          }
          Err(e) => {
            eprintln!("sharingan web: failed to open {}: {}", path_str, e);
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

              let undo_val = mask.undo_available();

              json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                  "files": files_map,
                  "skeleton": skeleton,
                  "nodes": nodes_list,
                  "edges": edges_list,
                  "undo_available": undo_val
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

    // Static files.
    let mut file_path = dist_root.clone();

    // Strip the query string and leading slashes.
    let clean_url = url.split('?').next().unwrap_or("/").trim_start_matches('/');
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

    if !file_path.exists() {
      let body = "Sharingan UI Static Assets Missing.\n\n\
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

/// Echoes the request's Origin (already verified local), never `*`, so a dev
/// server on another localhost port can call the API.
fn add_cors_headers<R: std::io::Read>(response: &mut Response<R>, origin: Option<&str>) {
  if let Some(o) = origin {
    if let Ok(h) = Header::from_bytes(&b"Access-Control-Allow-Origin"[..], o.as_bytes()) {
      response.add_header(h);
    }
  }
  response.add_header(Header::from_bytes(&b"Access-Control-Allow-Methods"[..], &b"POST, GET, OPTIONS"[..]).unwrap());
  response.add_header(Header::from_bytes(&b"Access-Control-Allow-Headers"[..], &b"Content-Type, Authorization"[..]).unwrap());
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
    _ => "application/octet-stream".to_string(),
  }
}
