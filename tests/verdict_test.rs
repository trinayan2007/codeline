//! Call-site verdicts after signature changes, value references, and edit
//! matching: the cases a code review found.

use std::fs;
use std::path::{Path, PathBuf};

use sharingan::Mask;

fn fixture(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("sharingan-verdict-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn git_repo(root: &Path) {
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(root).output().unwrap();
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base"]);
}

/// Verdict per caller line after changing `lib.py` to `new_lib`.
fn verdicts(name: &str, lib: &str, new_lib: &str, main: &str) -> Vec<(u32, Option<String>)> {
    let root = fixture(name);
    write(&root, "lib.py", lib);
    write(&root, "main.py", main);
    git_repo(&root);
    fs::write(root.join("lib.py"), new_lib).unwrap();
    let mut mask = Mask::open(&root).unwrap();
    let c = mask.changes(None, 1).unwrap();
    assert!(c.changed.iter().any(|n| n.signature_changed), "signature change not detected");
    c.sites.iter().map(|s| (s.line, s.breaks.clone().flatten())).collect()
}

#[test]
fn the_call_checked_is_the_one_at_the_site() {
    let v = verdicts(
        "two-calls",
        "def f(a):\n    return a\n",
        "def f(a, b):\n    return a\n",
        "from lib import f\n\ndef run():\n    x = f(1, 2); y = f(1)\n    print(\"f(1)\"); return f(3, 4)\n",
    );
    let broken: Vec<_> = v.iter().filter(|(_, b)| b.is_some()).collect();
    assert_eq!(broken.len(), 1, "{v:?}");
}

#[test]
fn comments_inside_a_multiline_call_are_not_arguments() {
    let v = verdicts(
        "comments",
        "def f(a):\n    return a\n",
        "def f(a, z=0):\n    return a\n",
        "from lib import f\n\ndef run():\n    return f(\n        1,  # first, the only one\n    )\n",
    );
    assert_eq!(v, vec![(4, None)]);
}

#[test]
fn instance_method_called_on_the_class_passes_self_explicitly() {
    let v = verdicts(
        "unbound",
        "class C:\n    def m(self, x):\n        return x\n",
        "class C:\n    def m(self, x, *, k=0):\n        return x\n",
        "from lib import C\n\ndef run(obj):\n    C.m(obj, 1)\n    c = C()\n    c.m(1)\n",
    );
    assert!(v.iter().all(|(_, b)| b.is_none()), "{v:?}");
    assert_eq!(v.len(), 2);
}

#[test]
fn a_change_inside_a_multiline_signature_is_checked() {
    let v = verdicts(
        "multiline",
        "def f(\n    a,\n):\n    return a\n",
        "def f(\n    a,\n    b,\n):\n    return a\n",
        "from lib import f\n\ndef run():\n    return f(1)\n",
    );
    assert_eq!(v.len(), 1);
    assert!(v[0].1.is_some(), "f(1) must break: {v:?}");
}

#[test]
fn an_edit_that_changes_a_multiline_signature_reports_broken_callers() {
    let root = fixture("edit-multiline");
    write(&root, "lib.py", "def f(\n    a,\n):\n    return a\n");
    write(&root, "main.py", "from lib import f\n\ndef run():\n    return f(1)\n");
    let mut mask = Mask::open(&root).unwrap();
    let r = mask.edit("f", "    a,\n", "    a,\n    b,\n", None).unwrap();
    assert_eq!(r.broken.len(), 1, "{:?}", r.broken);
}

#[test]
fn a_function_stored_as_a_value_is_reported() {
    let root = fixture("value-ref");
    write(&root, "pkg/parser.py", "def get(value):\n    return value\n");
    write(
        &root,
        "pkg/registry.py",
        "from pkg import parser\n\nclass H:\n    value_parser = staticmethod(parser.get)\n\n    @classmethod\n    def parse(cls, v):\n        return cls.value_parser(v)\n",
    );
    let mask = Mask::open(&root).unwrap();
    let refs = mask.value_references("pkg/parser.py#fn:get");
    assert_eq!(refs.len(), 1, "{refs:?}");
    assert!(refs[0].text.contains("staticmethod(parser.get)"));
}

#[test]
fn trimmed_whitespace_retry_does_not_match_inside_a_longer_token() {
    let root = fixture("trim");
    write(&root, "m.py", "def g():\n    x = 10\n    return x\n");
    let mut mask = Mask::open(&root).unwrap();
    assert!(mask.edit("g", "x = 1\n", "x = 2\n", None).is_err());
    assert!(fs::read_to_string(root.join("m.py")).unwrap().contains("x = 10"));
}
