//! Web Server over tiny-http - serves static files from `dashboard/dist`
//! and processes JSON-RPC API requests on `/api`.
//!
//! The server binds to a port and optionally starts without an active mask.
//! The `web/open` RPC call lets the UI pick any local directory at runtime
//! and re-initialize the mask on that path.

use std::fs;
use std::path::{Path, PathBuf};
use tiny_http::{Server, Response, Header, Method};
use serde_json::{json, Value};
use anyhow::Result;

use crate::mask::Mask;
use crate::mcp::call_tool;

pub fn serve(root: &Path, port: u16) -> Result<()> {
  let addr = format!("0.0.0.0:{}", port);
  let server = Server::http(&addr).map_err(|e| anyhow::anyhow!("Failed to start server: {}", e))?;

  // The mask is optional at startup — the UI can call web/open to set it.
  let initial_root = if root.to_str().map(|s| s == ".").unwrap_or(false) {
    None
  } else {
    Some(Mask::open(root)?)
  };
  let mut mask_opt: Option<Mask> = initial_root;
  // dashboard/dist is always relative to the sharingan binary's own directory.
  // We derive it from the current exe path so serve-web works from any cwd.
  let exe_dir: PathBuf = std::env::current_exe()
    .ok()
    .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    .unwrap_or_else(|| PathBuf::from("."));
  // Walk up from the exe to find the repo root (contains dashboard/dist).
  // For dev builds the exe is deep inside target/; for installed binaries it
  // sits next to the dashboard/dist bundle.
  let dist_root = find_dist_root(&exe_dir);

  eprintln!("Sharingan Web UI Server running on http://localhost:{}...", port);
  eprintln!("Open the URL in your browser, then choose a local codebase to index.");

  for mut request in server.incoming_requests() {
    let url = request.url().to_string();
    let method = request.method().clone();

    // 1. CORS Preflight pre-handling
    if method == Method::Options {
      let mut response = Response::empty(204);
      add_cors_headers(&mut response);
      let _ = request.respond(response);
      continue;
    }

    // 2. API Endpoint
    if url == "/api" && method == Method::Post {
      let mut body = String::new();
      if let Err(e) = request.as_reader().read_to_string(&mut body) {
        let _ = respond_error(request, -32700, &format!("Parse error: {}", e));
        continue;
      }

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

      // --- web/open: switch the active codebase at runtime ---
      if method_name == "web/open" {
        let path_str = params.get("path").and_then(Value::as_str).unwrap_or("");
        if path_str.is_empty() {
          // No path given — return current status only.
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
              // Collect File Mapping — every symbol (not just top-level), with its
              // structural parent so the dashboard can render the real nesting
              // (class/impl -> methods) instead of flattening it away.
              let mut files_map: std::collections::HashMap<String, Vec<Value>> = std::collections::HashMap::new();
              for n in mask.index.graph.nodes() {
                let scope = n.id.split('#').nth(1).unwrap_or("");
                let parent = scope.rfind('/').map(|idx| format!("{}#{}", n.file, &scope[..idx]));
                let sym_info = json!({
                  "id": n.id.clone(),
                  "name": n.name.clone(),
                  "kind": format!("{:?}", n.kind),
                  "file": n.file.clone(),
                  "parent": parent,
                  "line": n.span.start_line,
                });
                files_map.entry(n.file.clone()).or_default().push(sym_info);
              }

              // Collect nodes list
              let nodes_list: Vec<Value> = mask.index.graph.nodes().map(|n| {
                json!({
                  "id": n.id.clone(),
                  "name": n.name.clone(),
                  "kind": format!("{:?}", n.kind),
                  "file": n.file.clone(),
                })
              }).collect();

              // Collect edges list
              let edges_list: Vec<Value> = mask.index.graph.edges().map(|e| {
                json!({
                  "from": e.from.clone(),
                  "to": e.to.clone(),
                  "kind": format!("{:?}", e.kind),
                  "confidence": e.confidence,
                })
              }).collect();

              let undo_val = mask.undo_available();

              json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                  "files": files_map,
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

    // 3. Static Asset Serving
    let mut file_path = dist_root.clone();

    // Clean up the URL path and prevent directory traversal
    let clean_url = url.split('?').next().unwrap_or("/").trim_start_matches('/');
    if clean_url.is_empty() || clean_url == "index.html" {
      file_path.push("index.html");
    } else {
      file_path.push(clean_url);
    }

    // If file doesn't exist, fall back to index.html for React Router SPA navigation
    if !file_path.exists() || file_path.is_dir() {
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
      let mut response = Response::from_data(file_bytes)
        .with_status_code(200)
        .with_header(Header::from_bytes(&b"Content-Type"[..], mime_type.as_bytes()).unwrap());
      add_cors_headers(&mut response);
      let _ = request.respond(response);
    } else {
      let response = Response::from_string("Internal server error reading static asset.")
        .with_status_code(500);
      let _ = request.respond(response);
    }
  }

  Ok(())
}

/// Walk up from `exe_dir` to find a directory containing `dashboard/dist`.
/// Falls back to the exe directory itself (useful when binary is installed next
/// to the dist bundle).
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
  // Last resort: cwd
  std::env::current_dir()
    .unwrap_or_else(|_| PathBuf::from("."))
    .join("dashboard")
    .join("dist")
}

/// Serialize a JSON value and send it as a 200 application/json response.
fn send_json(request: tiny_http::Request, val: &Value) {
  let resp_bytes = serde_json::to_vec(val).unwrap_or_default();
  let mut response = Response::from_data(resp_bytes)
    .with_status_code(200)
    .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).unwrap());
  add_cors_headers(&mut response);
  let _ = request.respond(response);
}

fn add_cors_headers<R: std::io::Read>(response: &mut Response<R>) {
  response.add_header(Header::from_bytes(&b"Access-Control-Allow-Origin"[..], &b"*"[..]).unwrap());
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
  add_cors_headers(&mut response);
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
