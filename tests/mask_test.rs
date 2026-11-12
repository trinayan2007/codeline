//! End-to-end tests of the mask: the write-through editing surface.
//! These prove the thesis — edits flow through the graph, land in real files,
//! and the graph is already current afterwards.

use std::fs;
use std::path::{Path, PathBuf};

use sharingan::{EdgeKind, Mask};

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("sharingan-mask-tests")
        .join(format!("{name}-{}", std::process::id()));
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

fn two_file_repo(root: &Path) {
    write(root, "a.py", "def helper():\n    return 1\n");
    write(
        root,
        "b.py",
        "from a import helper\n\ndef caller():\n    return helper()\n",
    );
}

#[test]
fn replace_body_edits_disk_updates_graph_and_reports_impact() {
    let root = fixture("replace");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let view = mask.read("a.py#fn:helper").unwrap();
    let receipt = mask
        .replace_body(
            "a.py#fn:helper",
            "def helper():\n    return 42\n".trim_end(),
            &view.content_hash,
        )
        .unwrap();

    // Disk changed, exactly within the span.
    let on_disk = fs::read_to_string(root.join("a.py")).unwrap();
    assert!(on_disk.contains("return 42"), "edit must land on disk");

    // Graph is already current — same id, new body, new hash.
    let node = mask.index.graph.node("a.py#fn:helper").unwrap();
    assert!(node.body.contains("return 42"));
    let new_hash = receipt.new_hash.as_deref().expect("receipt must carry the new hash");
    assert_ne!(new_hash, view.content_hash, "hash must change with the body");

    // The receipt warns us who is affected — caller() must be in the radius.
    assert!(
        receipt.impact.iter().any(|h| h.id == "b.py#fn:caller"),
        "blast radius must arrive with the edit receipt"
    );
    assert!(!receipt.id_changed);
}

#[test]
fn stale_hash_is_rejected_with_current_body() {
    let root = fixture("cas");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let err = mask
        .replace_body("a.py#fn:helper", "def helper():\n    return 0\n", "deadbeef")
        .unwrap_err();
    assert!(err.to_string().contains("stale hash"), "CAS must reject: {err}");

    // Nothing was written.
    let on_disk = fs::read_to_string(root.join("a.py")).unwrap();
    assert!(on_disk.contains("return 1"));
}

#[test]
fn rename_rewrites_definition_callsite_and_import() {
    let root = fixture("rename");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let receipt = mask.rename("a.py#fn:helper", "compute").unwrap();
    assert_eq!(receipt.new_id.as_deref(), Some("a.py#fn:compute"));
    assert!(receipt.rewritten_sites >= 3, "def + call + import = 3 sites");

    let a = fs::read_to_string(root.join("a.py")).unwrap();
    let b = fs::read_to_string(root.join("b.py")).unwrap();
    assert!(a.contains("def compute()"), "definition renamed: {a}");
    assert!(b.contains("from a import compute"), "import renamed: {b}");
    assert!(b.contains("return compute()"), "call site renamed: {b}");
    assert!(!b.contains("helper"), "no stale references left: {b}");

    // And the graph rewired itself in the same transaction.
    let edges = mask.index.graph.out_edges("b.py#fn:caller");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).unwrap();
    assert_eq!(call.to, "a.py#fn:compute");
}

#[test]
fn undo_restores_previous_transaction() {
    let root = fixture("undo");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let before = fs::read_to_string(root.join("a.py")).unwrap();
    let view = mask.read("a.py#fn:helper").unwrap();
    mask.replace_body("a.py#fn:helper", "def helper():\n    return 99\n", &view.content_hash)
        .unwrap();
    assert!(fs::read_to_string(root.join("a.py")).unwrap().contains("99"));

    let restored = mask.undo().unwrap();
    assert_eq!(restored, vec!["a.py".to_string()]);
    assert_eq!(fs::read_to_string(root.join("a.py")).unwrap(), before);
    // Graph reconciled back too.
    assert!(mask.index.graph.node("a.py#fn:helper").unwrap().body.contains("return 1"));
}

#[test]
fn add_and_delete_symbol_roundtrip() {
    let root = fixture("addel");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let receipt = mask
        .add_symbol("c.py", "def fresh():\n    return 'new'", "end")
        .unwrap();
    assert_eq!(receipt.new_ids, vec!["c.py#fn:fresh".to_string()]);
    assert!(fs::read_to_string(root.join("c.py")).unwrap().contains("def fresh"));

    let view = mask.read("c.py#fn:fresh").unwrap();
    mask.delete_symbol("c.py#fn:fresh", &view.content_hash).unwrap();
    assert!(mask.index.graph.node("c.py#fn:fresh").is_none());
    assert!(!fs::read_to_string(root.join("c.py")).unwrap().contains("def fresh"));
}

#[test]
fn human_edits_are_reconciled_before_any_operation() {
    let root = fixture("humans");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    // A human (or git pull) edits a file behind the mask's back.
    write(
        &root,
        "a.py",
        "def helper():\n    return 1\n\ndef human_added():\n    return 'hi'\n",
    );

    // The next mask operation must see the human's work — read-repair.
    let hits = mask.search("human_added", 10).unwrap();
    assert_eq!(hits.len(), 1, "read-repair must pick up external edits");

    // And editing through the mask still works against the fresh truth.
    let view = mask.read("a.py#fn:human_added").unwrap();
    let receipt = mask
        .replace_body(
            "a.py#fn:human_added",
            "def human_added():\n    return 'hello'",
            &view.content_hash,
        )
        .unwrap();
    assert!(receipt.ok);
    assert!(fs::read_to_string(root.join("a.py")).unwrap().contains("'hello'"));
}

#[test]
fn bm25_search_finds_body_words_and_split_identifiers() {
    let root = fixture("bm25");
    write(
        &root,
        "net.py",
        "def send_with_retry(url):\n    \"\"\"Retries with exponential backoff before giving up.\"\"\"\n    return url\n",
    );
    write(&root, "other.py", "def unrelated():\n    return 0\n");
    let mut mask = Mask::open(&root).unwrap();

    // A body-only word: substring matching over names would miss it.
    let hits = mask.search("backoff", 10).unwrap();
    assert!(
        hits.iter().any(|h| h.id == "net.py#fn:send_with_retry"),
        "BM25 must surface body content: {hits:?}"
    );

    // Split-identifier query: "retry" is one word of send_with_retry.
    let hits = mask.search("retry send", 10).unwrap();
    assert_eq!(hits.first().map(|h| h.id.as_str()), Some("net.py#fn:send_with_retry"));
}

#[test]
fn warm_start_loads_snapshot_and_stays_correct() {
    let root = fixture("warm");
    two_file_repo(&root);

    // First open builds and writes the snapshot.
    drop(Mask::open(&root).unwrap());
    assert!(root.join(".sharingan").join("index.json").exists());

    // Second open warm-starts — and must still see subsequent human edits.
    write(&root, "c.py", "def newcomer():\n    return 3\n");
    let mut mask = Mask::open(&root).unwrap();
    let hits = mask.search("newcomer", 5).unwrap();
    assert_eq!(hits.len(), 1, "warm start must reconcile new files");
}

#[test]
fn replace_body_rejects_syntax_errors_before_writing() {
    let root = fixture("syntax-guard");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let view = mask.read("a.py#fn:helper").unwrap();
    let before = fs::read(root.join("a.py")).unwrap();

    // Unbalanced parenthesis — tree-sitter will mark this with an ERROR node.
    let err = mask
        .replace_body("a.py#fn:helper", "def helper():\n    return (1", &view.content_hash)
        .expect_err("a syntactically broken edit must be rejected");
    assert!(
        err.to_string().contains("syntax error"),
        "error should explain why: {err}"
    );

    // Nothing should have been written, and there's nothing to undo.
    let after = fs::read(root.join("a.py")).unwrap();
    assert_eq!(before, after, "file must be untouched when the edit is rejected");
    assert!(!mask.undo_available(), "a rejected edit must not open an undo transaction");
}

#[test]
fn renaming_inside_replace_body_is_detected_and_warned() {
    let root = fixture("sneaky");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let view = mask.read("a.py#fn:helper").unwrap();
    let receipt = mask
        .replace_body(
            "a.py#fn:helper",
            "def sneaky_rename():\n    return 1",
            &view.content_hash,
        )
        .unwrap();
    assert!(receipt.id_changed, "identity change must be detected");
    assert_eq!(receipt.new_ids, vec!["a.py#fn:sneaky_rename".to_string()]);
    assert!(
        receipt.warnings.iter().any(|w| w.contains("rename")),
        "must warn that callers were not rewritten"
    );
}

#[test]
fn replace_body_that_destroys_the_symbol_is_reported_as_failed() {
    let root = fixture("vanish");
    two_file_repo(&root);
    let mut mask = Mask::open(&root).unwrap();

    let view = mask.read("a.py#fn:helper").unwrap();
    // Comment out the def line entirely — nothing parses as a symbol here
    // anymore. The write still lands on disk (CAS checks "did you read the
    // current body", not syntax), but the receipt must say so honestly
    // instead of misreporting it as a rename.
    let receipt = mask
        .replace_body(
            "a.py#fn:helper",
            "# def helper():\n#     return 1",
            &view.content_hash,
        )
        .unwrap();

    assert!(
        !receipt.ok,
        "a write that destroys the symbol must not be reported as ok"
    );
    assert!(receipt.new_ids.is_empty());
    assert!(
        receipt
            .warnings
            .iter()
            .any(|w| w.contains("no symbol now parses")),
        "must warn plainly instead of claiming a rename"
    );
}
