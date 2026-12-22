//! Tests for: no guessed call edges, rename rewriting only the right tokens,
//! writes staying inside the repo, the hash guard rejecting stale edits, undo
//! not overwriting later changes, and `init` preserving existing config.

use std::fs;
use std::path::{Path, PathBuf};

use codeline::{EdgeKind, Index, Mask};

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("codeline-tests")
        .join(format!("hard-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn calls(index: &Index, id: &str) -> Vec<String> {
    let mut v: Vec<String> = index
        .graph
        .out_edges(id)
        .into_iter()
        .filter(|e| e.kind == EdgeKind::Calls)
        .map(|e| e.to.clone())
        .collect();
    v.sort();
    v
}

// --- edges are certain or absent ------------------------------------------

#[test]
fn builtins_and_untyped_receivers_are_never_linked_by_name() {
    let root = fixture("guess");
    write(&root, "storage.py", "def open(path):\n    return path\n");
    write(&root, "q.py", "class Q:\n    def read(self):\n        return 1\n");
    write(&root, "main.py", "def main():\n    with open('x') as f:\n        return f.read()\n");
    let index = Index::build(&root).unwrap();
    assert!(calls(&index, "main.py#fn:main").is_empty(), "{:?}", calls(&index, "main.py#fn:main"));
}

#[test]
fn legitimate_name_scopes_still_resolve() {
    let root = fixture("scopes");
    // Same-file shadowing (Python).
    write(&root, "a.py", "def open(p):\n    return p\n\ndef go():\n    return open('x')\n");
    // C: one global namespace.
    write(&root, "util.c", "int helper(void) { return 1; }\n");
    write(&root, "main.c", "int helper(void);\nint main(void) { return helper(); }\n");
    // Go: same package (directory), no import needed.
    write(&root, "pkg/a.go", "package pkg\n\nfunc Helper() int { return 1 }\n");
    write(&root, "pkg/b.go", "package pkg\n\nfunc Use() int { return Helper() }\n");
    // Static call on a class name.
    write(&root, "svc.py", "class Svc:\n    @staticmethod\n    def ping():\n        return 1\n\ndef go():\n    return Svc.ping()\n");
    let index = Index::build(&root).unwrap();
    assert_eq!(calls(&index, "a.py#fn:go"), vec!["a.py#fn:open"]);
    assert_eq!(calls(&index, "main.c#fn:main"), vec!["util.c#fn:helper"]);
    assert_eq!(calls(&index, "pkg/b.go#fn:Use"), vec!["pkg/a.go#fn:Helper"]);
    assert_eq!(calls(&index, "svc.py#fn:go"), vec!["svc.py#class:Svc/method:ping"]);
}

#[test]
fn imports_never_cross_languages() {
    let root = fixture("xlang");
    write(&root, "src/app.ts", "import { helper } from \"./util\";\nexport function main() { return helper(); }\n");
    write(&root, "src/util.py", "def helper():\n    pass\n");
    let index = Index::build(&root).unwrap();
    assert!(calls(&index, "src/app.ts#fn:main").is_empty());
    assert!(index
        .graph
        .out_edges("src/app.ts#heading")
        .iter()
        .all(|e| !e.to.starts_with("src/util.py")));
}

// --- rename rewrites exactly the right tokens -----------------------------

#[test]
fn rename_never_touches_arguments_other_modules_or_module_paths() {
    let root = fixture("rename");
    write(
        &root,
        "box.py",
        "class Box:\n    def size(self):\n        return 1\n\ndef wrap(size):\n    return Box()\n\ndef use(size):\n    b = Box()\n    return b.size()\n",
    );
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(&root, "b.py", "def helper():\n    return 2\n");
    write(&root, "c.py", "from b import helper\nfrom a import helper as h\n\ndef go():\n    return helper() + h()\n");
    write(&root, "util.py", "def util():\n    return 1\n");
    write(&root, "main.py", "from util import util\n\ndef go():\n    return util()\n");
    let mut mask = Mask::open(&root).unwrap();

    mask.rename("Box.size", "length").unwrap();
    let src = fs::read_to_string(root.join("box.py")).unwrap();
    assert!(src.contains("def wrap(size):") && src.contains("def use(size):"), "{src}");
    assert!(src.contains("return b.length()") && src.contains("def length(self):"), "{src}");

    mask.rename("a.py#fn:helper", "assist").unwrap();
    assert_eq!(
        fs::read_to_string(root.join("c.py")).unwrap(),
        "from b import helper\nfrom a import assist as h\n\ndef go():\n    return helper() + h()\n"
    );

    mask.rename("util.py#fn:util", "utility").unwrap();
    assert_eq!(
        fs::read_to_string(root.join("main.py")).unwrap(),
        "from util import utility\n\ndef go():\n    return utility()\n"
    );
}

// --- writes stay inside the repo ------------------------------------------

#[test]
fn writes_outside_the_repo_are_refused() {
    let root = fixture("confine");
    let outside = fixture("confine-outside");
    write(&root, "a.py", "def f():\n    return 1\n");
    write(&outside, "secret.py", "X = 1\n");
    let mut mask = Mask::open(&root).unwrap();
    assert!(mask.add_symbol("../escaped.py", "x = 1", "end").is_err());
    assert!(mask.add_symbol(outside.join("abs.py").to_str().unwrap(), "x = 1", "end").is_err());
    assert!(!root.parent().unwrap().join("escaped.py").exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(outside.join("secret.py"), root.join("link.py")).unwrap();
        assert!(mask.add_symbol("link.py", "y = 2", "end").is_err());
        assert_eq!(fs::read_to_string(outside.join("secret.py")).unwrap(), "X = 1\n");
    }
    // A normal relative path (even with ./) still works.
    mask.add_symbol("./new.py", "def g():\n    return 2", "end").unwrap();
    assert!(root.join("new.py").exists());
}

// --- the hash guard can't be bypassed --------------------------------------

#[test]
fn same_size_same_mtime_rewrite_is_caught_before_splicing() {
    let root = fixture("stale");
    write(&root, "a.py", "def g():\n    return 1\n");
    let mut mask = Mask::open(&root).unwrap();
    let view = mask.read("g").unwrap();
    let path = root.join("a.py");
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    fs::write(&path, "def g():\n    return 7\n").unwrap(); // same size
    fs::File::options().write(true).open(&path).unwrap().set_modified(mtime).unwrap();

    let err = mask.replace_body("g", "def g():\n    return 9", &view.content_hash).unwrap_err();
    assert!(err.to_string().contains("changed on disk"), "{err}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "def g():\n    return 7\n");
}

#[test]
fn undo_refuses_to_overwrite_later_changes() {
    let root = fixture("undo");
    write(&root, "a.py", "def h():\n    return 2\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("h", "return 2", "return 3", None).unwrap();
    fs::write(root.join("a.py"), "def h():\n    return 3\n\nX = 1\n").unwrap();
    assert!(mask.undo().is_err());
    assert!(fs::read_to_string(root.join("a.py")).unwrap().contains("X = 1"));
}

#[cfg(unix)]
#[test]
fn edits_keep_file_permissions() {
    use std::os::unix::fs::PermissionsExt;
    let root = fixture("perms");
    write(&root, "run.py", "def f():\n    return 1\n");
    fs::set_permissions(root.join("run.py"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("f", "return 1", "return 2", None).unwrap();
    let mode = fs::metadata(root.join("run.py")).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
}

// --- names and init ---------------------------------------------------------

#[test]
fn class_qualifier_is_never_a_filename_substring() {
    let root = fixture("qualifier");
    write(&root, "order.py", "class Order:\n    def save(self):\n        return 1\n");
    write(&root, "OrderExport.py", "def save():\n    return 2\n");
    let mask = Mask::open(&root).unwrap();
    assert_eq!(mask.resolve("Order.save").unwrap(), "order.py#class:Order/method:save");
}

#[test]
fn init_never_destroys_existing_config() {
    let root = fixture("init");
    let jsonc = "{\n  \"mcpServers\": { \"github\": { \"command\": \"gh\" } },\n}\n";
    write(&root, ".mcp.json", jsonc);
    assert!(codeline::usage::init(&root, false, false).is_err());
    assert_eq!(fs::read_to_string(root.join(".mcp.json")).unwrap(), jsonc);

    let other = fixture("init-utf8");
    fs::write(other.join(".gitignore"), b"build/\n\xff\n").unwrap();
    assert!(codeline::usage::init(&other, false, true).is_err());
    assert!(!other.join(".mcp.json").exists(), "nothing written when any input is unreadable");
    assert_eq!(fs::read(other.join(".gitignore")).unwrap(), b"build/\n\xff\n");

    let ok = fixture("init-ok");
    write(&ok, ".mcp.json", "{\"mcpServers\": {\"github\": {\"command\": \"gh\"}}}");
    codeline::usage::init(&ok, false, true).unwrap();
    let cfg = fs::read_to_string(ok.join(".mcp.json")).unwrap();
    assert!(cfg.contains("github") && cfg.contains("codeline"));
}

// --- server hardening -------------------------------------------------------

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_codeline");
const GOOD_TOKEN: &str = "test-token-0123456789abcdef";

/// Kills the child process when dropped, so a failing test leaves no server.
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn free_port() -> u16 {
    // Distinct per call within this process, so parallel tests never pick
    // the same port; probed to be free.
    use std::sync::atomic::{AtomicU16, Ordering};
    static NEXT: AtomicU16 = AtomicU16::new(0);
    let base = 20000 + (std::process::id() % 20000) as u16;
    loop {
        let port = base.wrapping_add(NEXT.fetch_add(1, Ordering::SeqCst) * 7) % 40000 + 20000;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

fn wait_for_port(port: u16) {
    for _ in 0..200 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("server on port {port} did not start");
}

/// One HTTP/1.1 request; returns (status, headers lowercased, body).
fn http(port: u16, method: &str, path: &str, headers: &[(&str, &str)], body: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = String::new();
    s.read_to_string(&mut raw).unwrap();
    let (head, body) = raw.split_once("\r\n\r\n").unwrap_or((raw.as_str(), ""));
    let status = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, head.to_ascii_lowercase(), body.to_string())
}

fn sample_repo(name: &str) -> PathBuf {
    let root = fixture(name);
    write(&root, "app.py", "def greet(name):\n    return 'hi ' + name\n");
    root
}

fn start_mcp(root: &Path, port: u16, extra: &[&str]) -> (Server, std::process::ChildStderr) {
    let mut child = Command::new(BIN)
        .arg("serve")
        .arg(root)
        .args(["--http", &port.to_string()])
        .args(extra)
        .env("CODELINE_TOKEN", GOOD_TOKEN)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let server = Server(child);
    wait_for_port(port);
    (server, stderr)
}

fn rpc(method: &str, params: serde_json::Value) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string()
}

#[test]
fn http_mcp_checks_token_path_origin_and_batch_size() {
    let root = sample_repo("http-mcp");
    let port = free_port();
    let (server, mut stderr) = start_mcp(&root, port, &[]);
    let bearer = format!("Bearer {GOOD_TOKEN}");
    let auth = [("Authorization", bearer.as_str()), ("Content-Type", "application/json")];
    let list = rpc("tools/list", serde_json::json!({}));

    // Only /mcp is served.
    assert_eq!(http(port, "POST", "/", &auth, &list).0, 404);
    assert_eq!(http(port, "POST", "/other", &auth, &list).0, 404);
    // Token required.
    assert_eq!(http(port, "POST", "/mcp", &[("Content-Type", "application/json")], &list).0, 401);
    let wrong = [("Authorization", "Bearer wrong-token-0123456789"), ("Content-Type", "application/json")];
    assert_eq!(http(port, "POST", "/mcp", &wrong, &list).0, 401);
    // Origin: absent or local is fine, anything else is refused.
    let (status, _, body) = http(port, "POST", "/mcp", &auth, &list);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"history\"") && body.contains("dry_run") && body.contains("steps"), "{body}");
    let mut with_origin = auth.to_vec();
    with_origin.push(("Origin", "http://localhost:5173"));
    assert_eq!(http(port, "POST", "/mcp", &with_origin, &list).0, 200);
    for bad in ["https://evil.example", "null", "http://localhost.evil.example"] {
        let mut h = auth.to_vec();
        h.push(("Origin", bad));
        assert_eq!(http(port, "POST", "/mcp", &h, &list).0, 403, "{bad}");
    }
    // A real tool call works.
    let call = rpc("tools/call", serde_json::json!({ "name": "read", "arguments": { "symbol": "greet" } }));
    let (_, _, body) = http(port, "POST", "/mcp", &auth, &call);
    assert!(body.contains("hi ") && body.contains("\"isError\":false"), "{body}");
    // Batches: 50 calls accepted, 51 refused whole.
    let batch = |n: usize| {
        let v: Vec<serde_json::Value> = (0..n).map(|i| serde_json::json!({ "jsonrpc": "2.0", "id": i, "method": "ping" })).collect();
        serde_json::Value::Array(v).to_string()
    };
    let (_, _, body) = http(port, "POST", "/mcp", &auth, &batch(50));
    assert_eq!(serde_json::from_str::<serde_json::Value>(&body).unwrap().as_array().unwrap().len(), 50);
    let (_, _, body) = http(port, "POST", "/mcp", &auth, &batch(51));
    assert!(body.contains("-32600") && body.contains("at most 50"), "{body}");

    // The token never appears in the log.
    drop(server);
    let mut log = String::new();
    stderr.read_to_string(&mut log).unwrap();
    assert!(!log.contains(GOOD_TOKEN), "token printed: {log}");
}

#[test]
fn http_mcp_token_sources_and_minimum_length() {
    use codeline::netguard::{resolve_token, TokenSource};
    let dir = fixture("tokens");
    let file = dir.join("tok");
    fs::write(&file, format!("{GOOD_TOKEN}\n")).unwrap();
    assert_eq!(resolve_token(Some("flag-token-0123456789"), Some(&file), Some("env-token-0123456789")).unwrap(),
        (GOOD_TOKEN.to_string(), TokenSource::File));
    assert_eq!(resolve_token(Some("flag-token-0123456789"), None, Some("env-token-0123456789")).unwrap().1, TokenSource::Env);
    assert_eq!(resolve_token(Some("flag-token-0123456789"), None, None).unwrap().1, TokenSource::Flag);
    assert_eq!(resolve_token(None, None, None).unwrap().1, TokenSource::Generated);
    let err = resolve_token(None, None, Some("short")).unwrap_err().to_string();
    assert!(err.contains("16") && !err.contains("short"), "{err}");
    fs::write(&file, "tooshort").unwrap();
    assert!(resolve_token(None, Some(&file), None).is_err());

    // The binary refuses a short token and warns about --token.
    let root = sample_repo("tokens-bin");
    let out = Command::new(BIN)
        .arg("serve").arg(&root).args(["--http", &free_port().to_string()])
        .env("CODELINE_TOKEN", "short").stdin(Stdio::null()).output().unwrap();
    assert!(!out.status.success());
    let port = free_port();
    let mut child = Command::new(BIN)
        .arg("serve").arg(&root).args(["--http", &port.to_string(), "--token", "flag-token-0123456789"])
        .env_remove("CODELINE_TOKEN").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .spawn().unwrap();
    let mut first = String::new();
    BufReader::new(child.stderr.take().unwrap()).read_line(&mut first).unwrap();
    let _server = Server(child);
    assert!(first.contains("process list"), "{first}");
}

#[test]
fn read_only_hides_and_refuses_write_tools() {
    let defs = codeline::mcp::tool_definitions(true);
    let names: Vec<&str> = defs.as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    for w in codeline::mcp::WRITE_TOOLS {
        assert!(!names.contains(w), "{w} listed in read-only mode");
    }
    assert!(names.contains(&"read") && names.contains(&"history"));
    let all = codeline::mcp::tool_definitions(false);
    assert!(all.as_array().unwrap().iter().any(|t| t["name"] == "edit"));

    // Over HTTP with --read-only: an edit is refused and the file unchanged.
    let root = sample_repo("read-only");
    let port = free_port();
    let (_server, _stderr) = start_mcp(&root, port, &["--read-only"]);
    let bearer = format!("Bearer {GOOD_TOKEN}");
    let auth = [("Authorization", bearer.as_str()), ("Content-Type", "application/json")];
    let (_, _, body) = http(port, "POST", "/mcp", &auth, &rpc("tools/list", serde_json::json!({})));
    assert!(!body.contains("\"edit\"") && body.contains("\"read\""), "{body}");
    let call = rpc("tools/call", serde_json::json!({ "name": "edit",
        "arguments": { "symbol": "greet", "old": "'hi '", "new": "'bye '" } }));
    let (_, _, body) = http(port, "POST", "/mcp", &auth, &call);
    assert!(body.contains("\"isError\":true") && body.contains("read-only"), "{body}");
    assert!(fs::read_to_string(root.join("app.py")).unwrap().contains("'hi '"));
}

/// Starts serve-web and returns the server and the token from the printed URL.
fn start_web(root: &Path, port: u16, extra: &[&str]) -> (Server, String) {
    let mut child = Command::new(BIN)
        .arg("serve-web").arg(root).args(["--port", &port.to_string()]).args(extra)
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped())
        .spawn().unwrap();
    let mut reader = BufReader::new(child.stderr.take().unwrap());
    let server = Server(child);
    let mut token = String::new();
    for _ in 0..10 {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap() == 0 {
            break;
        }
        if let Some((_, t)) = line.trim().split_once("?token=") {
            token = t.to_string();
            break;
        }
    }
    assert_eq!(token.len(), 32, "no token URL printed");
    std::thread::spawn(move || { let _ = std::io::copy(&mut reader, &mut std::io::sink()); });
    wait_for_port(port);
    (server, token)
}

#[test]
fn dashboard_requires_token_own_origin_and_stays_in_its_directory() {
    let root = sample_repo("web");
    fs::create_dir_all(root.join("sub")).unwrap();
    write(&root, "sub/b.py", "def b():\n    return 2\n");
    let outside = fixture("web-outside");
    write(&outside, "secret.py", "def secret():\n    return 'x'\n");
    let port = free_port();
    let (_server, token) = start_web(&root, port, &[]);
    let json = ("Content-Type", "application/json");
    let state = rpc("web/state", serde_json::json!({}));

    // No token, wrong token: refused.
    assert_eq!(http(port, "POST", "/api", &[json], &state).0, 401);
    assert_eq!(http(port, "POST", "/api", &[json, ("X-Codeline-Token", "0123456789abcdef0123456789abcdef")], &state).0, 401);
    // With the token: works.
    let tok = ("X-Codeline-Token", token.as_str());
    let (status, _, body) = http(port, "POST", "/api", &[json, tok], &state);
    assert_eq!(status, 200);
    assert!(body.contains("app.py"), "{body}");
    // Own origin allowed and echoed; another localhost origin refused.
    let own = format!("http://localhost:{port}");
    let (status, head, _) = http(port, "POST", "/api", &[json, tok, ("Origin", own.as_str())], &state);
    assert_eq!(status, 200);
    assert!(head.contains(&format!("access-control-allow-origin: {own}")), "{head}");
    let (status, head, _) = http(port, "POST", "/api", &[json, tok, ("Origin", "http://localhost:5173")], &state);
    assert_eq!(status, 403);
    assert!(!head.contains("access-control-allow-origin"), "{head}");
    let (status, head, _) = http(port, "OPTIONS", "/api", &[("Origin", "http://127.0.0.1:1")], "");
    assert_eq!(status, 403);
    assert!(!head.contains("access-control-allow-origin"));

    // web/open: subdirectories only.
    let open = |p: &str| http(port, "POST", "/api", &[json, tok], &rpc("web/open", serde_json::json!({ "path": p }))).2;
    let body = open(outside.to_str().unwrap());
    assert!(body.contains("outside") && body.contains("error"), "{body}");
    let body = open(&format!("{}/sub/../..", root.display()));
    assert!(body.contains("error"), "{body}");
    let body = open("sub");
    assert!(body.contains("\"ok\":true"), "{body}");
    let body = open(root.to_str().unwrap());
    assert!(body.contains("\"ok\":true"), "{body}");

    // index.html: only with the token in the URL, and then with the token injected.
    let html = codeline::web_server::inject_token("<html><head><title>x</title></head></html>", &token);
    assert!(html.contains(&format!("<meta name=\"codeline-token\" content=\"{token}\"")));
    assert!(html.find("codeline-token").unwrap() < html.find("</head>").unwrap());
    let (status, _, body) = http(port, "GET", "/", &[], "");
    assert!(!body.contains(&token));
    if status != 404 {
        // dashboard/dist exists (built UI)
        assert_eq!(status, 401);
        let (status, _, body) = http(port, "GET", &format!("/?token={token}"), &[], "");
        assert_eq!(status, 200);
        assert!(body.contains(&format!("content=\"{token}\"")));
    }
}

#[test]
fn dashboard_read_only_refuses_writes() {
    let root = sample_repo("web-ro");
    let port = free_port();
    let (_server, token) = start_web(&root, port, &["--read-only"]);
    let h = [("Content-Type", "application/json"), ("X-Codeline-Token", token.as_str())];
    let body = http(port, "POST", "/api", &h, &rpc("edit", serde_json::json!({ "symbol": "greet", "old": "'hi '", "new": "'bye '" }))).2;
    assert!(body.contains("read-only"), "{body}");
    assert!(fs::read_to_string(root.join("app.py")).unwrap().contains("'hi '"));
}

#[test]
fn web_open_is_confined_to_the_served_directory() {
    let base = fixture("web-confine").canonicalize().unwrap();
    fs::create_dir_all(base.join("a/b")).unwrap();
    let outside = fixture("web-confine-out").canonicalize().unwrap();
    assert_eq!(codeline::web_server::confine(&base, "a/b").unwrap(), base.join("a/b"));
    assert!(codeline::web_server::confine(&base, "..").is_err());
    fs::create_dir_all(base.join(".git/hooks")).unwrap();
    assert!(codeline::web_server::confine(&base, ".git").is_err(), ".git must not open as a project");
    assert!(codeline::web_server::confine(&base, ".git/hooks").is_err());
    assert!(codeline::web_server::confine(&base, outside.to_str().unwrap()).is_err());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&outside, base.join("escape")).unwrap();
        assert!(codeline::web_server::confine(&base, "escape").is_err());
    }
}

// --- snapshot trust --------------------------------------------------------

/// Builds and saves a snapshot for `root`, applies `tamper` to its JSON, and
/// writes it back.
fn tamper_snapshot(root: &Path, tamper: impl FnOnce(&mut serde_json::Value)) {
    Index::build(root).unwrap().save(root).unwrap();
    let path = root.join(".codeline/index.json");
    let mut snap: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    tamper(&mut snap);
    fs::write(&path, serde_json::to_vec(&snap).unwrap()).unwrap();
}

/// Adds a text File node for `rel` to a snapshot, with no digest entry, so
/// `refresh` (which diffs digests) would never revisit it.
fn add_text_node(snap: &mut serde_json::Value, rel: &str, len: usize) {
    let template = snap["nodes"].as_array().unwrap().iter()
        .find(|n| n["kind"] == "File").unwrap().clone();
    let mut node = template;
    node["id"] = rel.into();
    node["file"] = rel.into();
    node["name"] = rel.into();
    node["lang"] = codeline::lang::TEXT_LANG.into();
    node["span"]["start_byte"] = 0.into();
    node["span"]["end_byte"] = len.into();
    snap["nodes"].as_array_mut().unwrap().push(node);
}

#[test]
fn tampered_snapshot_paths_are_never_trusted() {
    let outside = fixture("snap-outside");
    write(&outside, "secret.txt", "TOP SECRET\n");
    let cases: Vec<(&str, String)> = vec![
        ("dotdot", format!("../{}/secret.txt", outside.file_name().unwrap().to_str().unwrap())),
        ("absolute", outside.join("secret.txt").to_string_lossy().into_owned()),
        ("backslash", "..\\secret.txt".to_string()),
        ("ignored", ".env".to_string()),
        ("symlink", "link.txt".to_string()),
    ];
    for (name, rel) in cases {
        let root = fixture(&format!("snap-{name}"));
        // Put the outside dir next to the repo so `../<dir>/secret.txt` exists.
        let sibling = root.parent().unwrap().join(outside.file_name().unwrap());
        assert!(sibling.join("secret.txt").exists());
        write(&root, "app.py", "def greet():\n    return 1\n");
        write(&root, ".env", "TOP SECRET\n");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("link.txt")).unwrap();
        tamper_snapshot(&root, |s| add_text_node(s, &rel, 11));
        assert!(Index::load(&root).is_none(), "{name}: tampered snapshot accepted");

        let mut mask = Mask::open(&root).unwrap();
        let leaked = mask.read(&rel).map(|v| format!("{v:?}")).unwrap_or_default();
        assert!(!leaked.contains("TOP SECRET"), "{name}: read returned {leaked}");
        assert!(mask.index.graph.node(&rel).is_none(), "{name}: node kept");
        assert!(mask.read("greet").is_ok());
    }
}

#[test]
fn untampered_snapshot_still_loads() {
    let root = fixture("snap-ok");
    write(&root, "src/app.py", "def greet():\n    return 1\n");
    write(&root, "notes#1.md", "# Notes\n");
    Index::build(&root).unwrap().save(&root).unwrap();
    assert!(Index::load(&root).is_some());
}

#[cfg(unix)]
#[test]
fn symlinked_state_dir_is_neither_read_nor_written() {
    let root = fixture("snap-link");
    write(&root, "app.py", "def greet():\n    return 1\n");
    let elsewhere = fixture("snap-link-target");
    // A valid snapshot planted in the symlink target, naming a file that
    // only exists there.
    Index::build(&root).unwrap().save(&root).unwrap();
    fs::rename(root.join(".codeline/index.json"), elsewhere.join("index.json")).unwrap();
    fs::remove_dir_all(root.join(".codeline")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, root.join(".codeline")).unwrap();
    let before = fs::read(elsewhere.join("index.json")).unwrap();

    assert!(Index::load(&root).is_none());
    assert!(Index::build(&root).unwrap().save(&root).is_err());
    {
        let mut mask = Mask::open(&root).unwrap();
        assert!(mask.read("greet").is_ok());
        codeline::usage::log(mask.root(), "read", 1, 1, true, None);
    }
    assert_eq!(fs::read(elsewhere.join("index.json")).unwrap(), before, "snapshot written through the symlink");
    assert!(!elsewhere.join("usage.jsonl").exists(), "usage log written through the symlink");
}

// --- non-UTF-8 source --------------------------------------------------------

#[test]
fn non_utf8_source_is_opaque_not_mis_addressed() {
    let root = fixture("latin1");
    // 0xE9 is `é` in Latin-1; invalid UTF-8.
    fs::write(root.join("legacy.py"), b"# caf\xe9\ndef first():\n    return 1\n\ndef second():\n    return 2\n").unwrap();
    write(&root, "ok.py", "def fine():\n    return 3\n");
    let index = Index::build(&root).unwrap();
    let file = index.graph.node("legacy.py").expect("file node");
    assert_eq!(file.lang, codeline::lang::OPAQUE_LANG);
    assert!(file.signature.contains("UTF-8"), "{}", file.signature);
    assert!(index.graph.nodes().all(|n| n.file != "legacy.py" || n.id == "legacy.py"), "symbols extracted");
    assert!(index.graph.node("ok.py#fn:fine").is_some());

    let mut mask = Mask::open(&root).unwrap();
    assert!(mask.read("second").is_err() || !format!("{:?}", mask.read("second")).contains("legacy.py"));
    let before = fs::read(root.join("legacy.py")).unwrap();
    assert!(mask.edit("legacy.py", "return 2", "return 9", None).is_err());
    assert_eq!(fs::read(root.join("legacy.py")).unwrap(), before);
}

// --- .codeline is never indexed; init ignores it ----------------------------

#[test]
fn state_dir_is_never_walked_and_init_ignores_it() {
    let root = fixture("walk-state");
    write(&root, "app.py", "def greet():\n    return 1\n");
    write(&root, ".codeline/extra.py", "def hidden():\n    return 1\n");
    // Even a rule that un-ignores it must not make it indexed.
    write(&root, ".ignore", "!.codeline/\n");
    {
        let _mask = Mask::open(&root).unwrap();
    }
    let files: Vec<String> = codeline::walk::walk(&root).into_iter().map(|d| d.rel_path).collect();
    assert!(files.iter().all(|f| !f.starts_with(".codeline")), "{files:?}");
    assert!(files.contains(&"app.py".to_string()));

    let out = Command::new(BIN).arg("init").arg(&root).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let gi = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(gi.lines().any(|l| l == ".codeline/"), "{gi}");
    let again = fixture("walk-state-no");
    let out = Command::new(BIN).arg("init").arg(&again).arg("--no-gitignore").output().unwrap();
    assert!(out.status.success());
    assert!(!again.join(".gitignore").exists());
}

#[test]
fn http_clients_each_undo_only_their_own_edits() {
    let root = sample_repo("http-session");
    write(&root, "other.py", "def wave():\n    return 'hello'\n");
    let port = free_port();
    let (_server, _stderr) = start_mcp(&root, port, &[]);
    let bearer = format!("Bearer {GOOD_TOKEN}");
    let session = |head: &str| -> String {
        head.lines()
            .find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("mcp-session-id")).map(|(_, v)| v.trim().to_string()))
            .expect("initialize must return Mcp-Session-Id")
    };
    let base = [("Authorization", bearer.as_str()), ("Content-Type", "application/json")];
    let (_, head_a, _) = http(port, "POST", "/mcp", &base, &rpc("initialize", serde_json::json!({})));
    let (_, head_b, _) = http(port, "POST", "/mcp", &base, &rpc("initialize", serde_json::json!({})));
    let (sa, sb) = (session(&head_a), session(&head_b));
    assert_ne!(sa, sb);
    let call = |sid: &str, name: &str, args: serde_json::Value| {
        let h = [("Authorization", bearer.as_str()), ("Content-Type", "application/json"), ("Mcp-Session-Id", sid)];
        http(port, "POST", "/mcp", &h, &rpc("tools/call", serde_json::json!({ "name": name, "arguments": args }))).2
    };
    call(&sa, "edit", serde_json::json!({ "symbol": "greet", "old": "'hi '", "new": "'yo '" }));
    call(&sb, "edit", serde_json::json!({ "symbol": "wave", "old": "'hello'", "new": "'bye'" }));
    let out = call(&sa, "undo", serde_json::json!({}));
    assert!(out.contains("app.py"), "{out}");
    assert!(fs::read_to_string(root.join("app.py")).unwrap().contains("'hi '"));
    assert!(fs::read_to_string(root.join("other.py")).unwrap().contains("'bye'"), "client B's edit must stay");
}

#[test]
fn http_mcp_accepts_the_token_as_a_secret_url_path() {
    let root = sample_repo("url-token");
    let port = free_port();
    let (_server, _stderr) = start_mcp(&root, port, &[]);
    let json = [("Content-Type", "application/json")];
    let list = rpc("tools/list", serde_json::json!({}));
    let (status, _, body) = http(port, "POST", &format!("/mcp/{GOOD_TOKEN}"), &json, &list);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"read\""));
    let (status, _, _) = http(port, "POST", "/mcp/wrong-token-0123456789", &json, &list);
    assert_eq!(status, 401);
    let (status, _, _) = http(port, "POST", "/mcp", &json, &list);
    assert_eq!(status, 401, "the plain path still needs the bearer header");
}
