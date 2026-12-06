//! Tests for: no guessed call edges, rename rewriting only the right tokens,
//! writes staying inside the repo, the hash guard rejecting stale edits, undo
//! not overwriting later changes, and `init` preserving existing config.

use std::fs;
use std::path::{Path, PathBuf};

use sharingan::{EdgeKind, Index, Mask};

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("sharingan-tests")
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
    assert!(sharingan::usage::init(&root, false, false).is_err());
    assert_eq!(fs::read_to_string(root.join(".mcp.json")).unwrap(), jsonc);

    let other = fixture("init-utf8");
    fs::write(other.join(".gitignore"), b"build/\n\xff\n").unwrap();
    assert!(sharingan::usage::init(&other, false, true).is_err());
    assert!(!other.join(".mcp.json").exists(), "nothing written when any input is unreadable");
    assert_eq!(fs::read(other.join(".gitignore")).unwrap(), b"build/\n\xff\n");

    let ok = fixture("init-ok");
    write(&ok, ".mcp.json", "{\"mcpServers\": {\"github\": {\"command\": \"gh\"}}}");
    sharingan::usage::init(&ok, false, true).unwrap();
    let cfg = fs::read_to_string(ok.join(".mcp.json")).unwrap();
    assert!(cfg.contains("github") && cfg.contains("sharingan"));
}
