//! Tests for the skeleton (dirs → files → regions) and full coverage: every
//! non-whitespace byte of every parsed file belongs to exactly one top-level
//! node (the heading, a symbol, or a loose region).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sharingan::{EdgeKind, Index, Mask, SymbolKind};

fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("sharingan-tests")
        .join(format!("skel-{name}-{}", std::process::id()));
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

const APP_PY: &str = "\"\"\"App entry.\"\"\"\nimport os\nfrom util import helper\n\nMAX_RETRIES = 3\nsetup_logging()\n\n@cached\ndef run():\n    return helper(1)\n\nif __name__ == \"__main__\":\n    run()\n";

/// Every parsed file in the index: no overlapping top-level regions, and
/// nothing but whitespace (or a byte-order mark) outside them.
fn assert_full_coverage(root: &Path, index: &Index) {
    let mut files: BTreeSet<&str> = BTreeSet::new();
    for n in index.graph.nodes() {
        if !n.kind.is_skeleton() {
            files.insert(n.file.as_str());
        }
    }
    assert!(!files.is_empty());
    for file in files {
        let src = fs::read(root.join(file)).unwrap();
        let mut spans: Vec<(usize, usize, &str)> = index
            .graph
            .nodes()
            .filter(|n| n.file == file && !n.kind.is_skeleton())
            .map(|n| (n.span.start_byte, n.span.end_byte, n.id.as_str()))
            .collect();
        spans.sort();
        let mut tops: Vec<(usize, usize, &str)> = Vec::new();
        for s in spans {
            if let Some(last) = tops.last() {
                if s.0 < last.1 {
                    assert!(s.1 <= last.1, "{} partially overlaps {} in {file}", s.2, last.2);
                    continue;
                }
            }
            tops.push(s);
        }
        let mut pos = 0;
        let check_gap = |from: usize, to: usize| {
            let gap = &src[from..to];
            let gap = gap.strip_prefix(b"\xef\xbb\xbf".as_slice()).unwrap_or(gap);
            assert!(
                gap.iter().all(|b| b.is_ascii_whitespace()),
                "unowned code in {file} at {from}..{to}: {:?}",
                String::from_utf8_lossy(gap)
            );
        };
        for (s, e, _) in &tops {
            check_gap(pos, *s);
            pos = pos.max(*e);
        }
        check_gap(pos, src.len());
    }
}

#[test]
fn every_line_of_a_file_has_an_owner() {
    let root = fixture("coverage");
    write(&root, "app.py", APP_PY);
    write(&root, "util.py", "def helper(x):\n    return x\n");
    write(
        &root,
        "web/b.ts",
        "import { thing } from \"./c\";\nexport const API_URL = \"x\";\n/** Main. */\nexport default function main() { return thing(); }\nexport abstract class Animal { static create() { return 1; } }\nnamespace NS { export function inNs() {} }\nconsole.log(main());\n",
    );
    write(&root, "web/c.ts", "export function thing() { return 1; }\n");
    write(
        &root,
        "lib.rs",
        "//! Crate docs.\nuse std::fmt;\npub static GLOBAL: i32 = 1;\nmacro_rules! m { () => {} }\n#[derive(Debug)]\n/// docs\npub struct Point { x: i32 }\nimpl<T> Wrapper<T> { fn get(&self) {} }\nfn main() { m!(); }\n",
    );
    write(
        &root,
        "srv/main.go",
        "package main\n\nimport \"fmt\"\n\nconst Pi = 3.14\n\ntype Box[T any] struct { v T }\n\nfunc (b *Box[T]) Get() T { return b.v }\n\nfunc main() { fmt.Println(Pi) }\n",
    );
    write(
        &root,
        "E.java",
        "package x;\nimport java.util.List;\npublic record Pt(int x) { int sum() { return x; } }\npublic class E { static { go(); } void go() {} }\n",
    );
    write(
        &root,
        "guard.h",
        "#ifndef GUARD_H\n#define GUARD_H\n#include <stdio.h>\n#define SQUARE(x) ((x)*(x))\nstatic int counter = 0;\nint add(int a, int b) { return a + b; }\n#endif\n",
    );
    write(&root, "s.css", "@import \"base.css\";\n.btn { color: red; }\n:root { --x: 1; }\na:hover { x: 1; }\n");
    write(&root, "page.html", "<html><body class=\"btn\"></body></html>\n");

    let index = Index::build(&root).unwrap();
    assert_full_coverage(&root, &index);
}

#[test]
fn heading_symbols_and_loose_regions_split_a_file() {
    let root = fixture("regions");
    write(&root, "app.py", APP_PY);
    write(&root, "util.py", "def helper(x):\n    return x\n");
    let index = Index::build(&root).unwrap();
    let g = &index.graph;

    let heading = g.node("app.py#heading").expect("heading node");
    assert_eq!(heading.kind, SymbolKind::Heading);
    assert!(heading.body.starts_with("\"\"\"App entry.\"\"\""));
    assert!(heading.body.contains("from util import helper"));

    let konst = g.node("app.py#const:MAX_RETRIES").expect("module constant");
    assert_eq!(konst.body, "MAX_RETRIES = 3");
    let setup = g.node("app.py#loose:after:const:MAX_RETRIES").expect("top-level call region");
    assert_eq!(setup.body, "setup_logging()");

    let run = g.node("app.py#fn:run").expect("run");
    assert!(run.body.starts_with("@cached\ndef run():"), "decorator belongs to the function");
    assert_eq!(run.signature, "def run():");

    let guard = g.node("app.py#loose:after:fn:run").expect("main guard region");
    assert!(guard.body.starts_with("if __name__"));

    // The File box contains the four regions, in file order.
    let mut kids: Vec<(usize, String)> = g
        .out_edges("app.py")
        .into_iter()
        .filter(|e| e.kind == EdgeKind::Contains)
        .map(|e| (g.node(&e.to).unwrap().span.start_byte, e.to.clone()))
        .collect();
    kids.sort();
    let kids: Vec<String> = kids.into_iter().map(|(_, id)| id).collect();
    assert_eq!(
        kids,
        vec![
            "app.py#heading",
            "app.py#const:MAX_RETRIES",
            "app.py#loose:after:const:MAX_RETRIES",
            "app.py#fn:run",
            "app.py#loose:after:fn:run"
        ]
    );
}

#[test]
fn top_level_code_is_wired_into_the_graph() {
    let root = fixture("nerves");
    write(&root, "app.py", APP_PY);
    write(&root, "util.py", "def helper(x):\n    return x\n");
    let index = Index::build(&root).unwrap();
    let g = &index.graph;

    // The main guard calls run(): blast radius of run now sees it.
    assert!(g
        .out_edges("app.py#loose:after:fn:run")
        .iter()
        .any(|e| e.kind == EdgeKind::Calls && e.to == "app.py#fn:run"));
    assert!(g.impact("app.py#fn:run", 2).iter().any(|h| h.id == "app.py#loose:after:fn:run"));

    // The heading owns the import, as a real edge to what it imports.
    assert!(g
        .out_edges("app.py#heading")
        .iter()
        .any(|e| e.kind == EdgeKind::Imports && e.to == "util.py#fn:helper"));
}

#[test]
fn module_and_package_imports_link_to_files_and_dirs() {
    let root = fixture("module-imports");
    write(&root, "pkg/tools.py", "def a():\n    return 1\n");
    write(&root, "main.py", "import pkg.tools\n\ndef go():\n    return tools.a()\n");
    write(&root, "util/helper.go", "package util\n\nfunc Helper() int { return 1 }\n");
    write(
        &root,
        "app/main.go",
        "package main\n\nimport \"example.com/proj/util\"\n\nfunc main() { util.Helper() }\n",
    );
    let index = Index::build(&root).unwrap();
    let g = &index.graph;
    assert!(g
        .out_edges("main.py#heading")
        .iter()
        .any(|e| e.kind == EdgeKind::Imports && e.to == "pkg/tools.py"));
    assert!(g
        .out_edges("app/main.go#heading")
        .iter()
        .any(|e| e.kind == EdgeKind::Imports && e.to == "util/"));
}

#[test]
fn the_skeleton_covers_every_file_including_non_code() {
    let root = fixture("skeleton");
    write(&root, "src/app.py", APP_PY);
    write(&root, "src/deep/x.py", "def x():\n    return 1\n");
    write(&root, "README.md", "# Title\n\nSome docs.\n");
    write(&root, "config/settings.yaml", "debug: true\n");
    fs::write(root.join("logo.png"), [0x89u8, b'P', b'N', b'G', 0, 0, 1, 2]).unwrap();

    let index = Index::build(&root).unwrap();
    let g = &index.graph;

    for d in ["src/", "src/deep/", "config/"] {
        assert_eq!(g.node(d).map(|n| n.kind), Some(SymbolKind::Dir), "dir {d}");
    }
    let has_child = |parent: &str, child: &str| {
        g.out_edges(parent).iter().any(|e| e.kind == EdgeKind::Contains && e.to == child)
    };
    assert!(has_child("src/", "src/app.py"));
    assert!(has_child("src/", "src/deep/"));
    assert!(has_child("src/deep/", "src/deep/x.py"));
    assert!(has_child("config/", "config/settings.yaml"));

    let readme = g.node("README.md").expect("non-code files are in the skeleton");
    assert_eq!(readme.kind, SymbolKind::File);
    assert_eq!(readme.body, "# Title\n\nSome docs.\n");
    let logo = g.node("logo.png").expect("binary files are in the skeleton");
    assert!(logo.body.is_empty());
    assert_eq!(g.node("src/app.py").unwrap().body, "", "parsed files are containers");
}

#[test]
fn skeleton_and_imports_stay_exact_under_incremental_updates() {
    let root = fixture("parity");
    write(&root, "app.py", APP_PY);
    write(&root, "util.py", "def helper(x):\n    return x\n");
    write(&root, "pkg/tools.py", "def a():\n    return 1\n");
    write(&root, "main.py", "import pkg.tools\nfrom util import helper\n\nX = helper(2)\n");
    write(&root, "notes.txt", "hello\n");

    let mut index = Index::build(&root).unwrap();

    // A burst of edits: move helper, add a dir, delete a file, edit loose
    // code and imports, edit a text file.
    write(&root, "util.py", "MODE = 1\n\ndef other():\n    return 0\n\ndef helper(x):\n    return x * 2\n");
    write(&root, "pkg/sub/new.py", "from pkg.tools import a\n\nVALUE = a()\n");
    fs::remove_file(root.join("notes.txt")).unwrap();
    write(&root, "app.py", &APP_PY.replace("MAX_RETRIES = 3", "MAX_RETRIES = 5\nTIMEOUT = 2"));
    write(&root, "main.py", "import pkg.tools\n\nX = 2\n");
    index.refresh(&root).unwrap();
    // Remove a whole directory's only file: its Dir node must go too.
    fs::remove_file(root.join("pkg/sub/new.py")).unwrap();
    index.refresh(&root).unwrap();

    let fresh = Index::build(&root).unwrap();
    assert_eq!(signature(&index), signature(&fresh), "incremental must equal a full rebuild");
    assert!(index.graph.node("pkg/sub/").is_none());
    assert!(index.graph.node("notes.txt").is_none());
}

#[test]
fn receiver_types_and_source_roots_stay_exact_under_incremental_updates() {
    let root = fixture("parity-types");
    write(&root, "repo.py", "class Repo:\n    def save(self):\n        return 1\n\nclass Store:\n    def save(self):\n        return 2\n");
    write(&root, "svc.py", "from repo import Repo, Store\n\nclass Service:\n    def __init__(self):\n        self.repo = Repo()\n");
    write(&root, "factory.py", "from svc import Service\n\ndef make() -> Service:\n    return Service()\n");
    write(&root, "main.py", "from factory import make\nimport tools\n\ndef run():\n    s = make()\n    tools.go()\n    return s.repo.save()\n");
    write(&root, "lib/tools.py", "def go():\n    return 1\n");
    write(&root, "pkgs/tools.py", "def go():\n    return 2\n");

    let mut index = Index::build(&root).unwrap();
    // A field binding changes in one file; a caller two files away depends on it.
    write(&root, "svc.py", "from repo import Repo, Store\n\nclass Service:\n    def __init__(self):\n        self.repo = Store()\n");
    index.refresh(&root).unwrap();
    assert_eq!(signature(&index), signature(&Index::build(&root).unwrap()), "after the field change");

    // A declared return type changes.
    write(&root, "factory.py", "from repo import Repo\n\ndef make() -> Repo:\n    return Repo()\n");
    index.refresh(&root).unwrap();
    assert_eq!(signature(&index), signature(&Index::build(&root).unwrap()), "after the return type change");

    // A package appears under pkgs/, making pkgs/ a source root that holds
    // a second `tools` module: `import tools` becomes ambiguous.
    write(&root, "pkgs/inner/__init__.py", "");
    index.refresh(&root).unwrap();
    assert_eq!(signature(&index), signature(&Index::build(&root).unwrap()), "after the source root change");
}

/// Order-independent fingerprint of a graph.
fn signature(index: &Index) -> (Vec<String>, Vec<String>) {
    let mut nodes: Vec<String> = index
        .graph
        .nodes()
        .map(|n| format!("{} {:?} {}..{} {}", n.id, n.kind, n.span.start_byte, n.span.end_byte, n.signature))
        .collect();
    nodes.sort();
    let mut edges: Vec<String> =
        index.graph.edges().map(|e| format!("{} -{:?}-> {}", e.from, e.kind, e.to)).collect();
    edges.sort();
    edges.dedup();
    (nodes, edges)
}

// ---------------------------------------------------------------------------
// Through the mask
// ---------------------------------------------------------------------------

#[test]
fn deleting_a_decorated_function_takes_its_decorator_with_it() {
    let root = fixture("del-decorated");
    write(
        &root,
        "a.py",
        "@decorator\ndef decorated(x):\n    return x\n\nasync def fetch_it():\n    return 1\n",
    );
    let mut mask = Mask::open(&root).unwrap();
    let view = mask.read("a.py#fn:decorated").unwrap();
    assert!(view.body.starts_with("@decorator"));
    mask.delete_symbol("a.py#fn:decorated", &view.content_hash).unwrap();
    let after = fs::read_to_string(root.join("a.py")).unwrap();
    assert!(!after.contains("@decorator"), "decorator must not be orphaned:\n{after}");
    assert!(after.contains("async def fetch_it"));
}

#[test]
fn headings_loose_code_and_text_files_are_editable() {
    let root = fixture("edit-regions");
    write(&root, "app.py", APP_PY);
    write(&root, "util.py", "def helper(x):\n    return x\n");
    write(&root, "README.md", "# Old\n");
    let mut mask = Mask::open(&root).unwrap();

    let h = mask.read("app.py#heading").unwrap();
    mask.replace_body(
        "app.py#heading",
        &h.body.replace("import os\n", "import os\nimport sys\n"),
        &h.content_hash,
    )
    .unwrap();
    let l = mask.read("app.py#loose:after:const:MAX_RETRIES").unwrap();
    mask.replace_body("app.py#loose:after:const:MAX_RETRIES", "setup_logging(verbose=True)", &l.content_hash).unwrap();
    mask.edit("MAX_RETRIES", "= 3", "= 9", None).unwrap();
    let r = mask.read("README.md").unwrap();
    mask.replace_body("README.md", "# New\n", &r.content_hash).unwrap();

    let app = fs::read_to_string(root.join("app.py")).unwrap();
    assert!(app.contains("import sys\n") && app.contains("MAX_RETRIES = 9\nsetup_logging(verbose=True)"));
    assert_eq!(fs::read_to_string(root.join("README.md")).unwrap(), "# New\n");

    // Structure is not editable as text.
    let f = mask.read("app.py").unwrap();
    assert!(!f.children.is_empty(), "a parsed file reads as its outline");
    assert!(mask.replace_body("app.py", "x", &f.content_hash).is_err());
    assert!(mask.rename("app.py#heading", "imports").is_err());
}

#[test]
fn rename_finds_the_name_past_a_doc_comment_that_mentions_it() {
    let root = fixture("rename-doc");
    write(
        &root,
        "lib.rs",
        "/// Calls helper twice; see helper docs.\nfn helper() -> u32 {\n    1\n}\n\nfn user() -> u32 {\n    helper()\n}\n",
    );
    let mut mask = Mask::open(&root).unwrap();
    let receipt = mask.rename("lib.rs#fn:helper", "assist").unwrap();
    assert_eq!(receipt.new_id.as_deref(), Some("lib.rs#fn:assist"));
    let src = fs::read_to_string(root.join("lib.rs")).unwrap();
    assert!(src.starts_with("/// Calls helper twice; see helper docs.\nfn assist()"), "{src}");
    assert!(src.contains("    assist()\n"));
}

#[test]
fn outline_and_map_show_the_boxes() {
    let root = fixture("outline");
    write(&root, "src/app.py", APP_PY);
    write(&root, "src/util.py", "def helper(x):\n    return x\n");
    write(&root, "README.md", "hi\n");
    let mut mask = Mask::open(&root).unwrap();

    let o = mask.outline("src/app.py").unwrap();
    let ids: Vec<&str> = o.children.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "src/app.py#heading",
            "src/app.py#const:MAX_RETRIES",
            "src/app.py#loose:after:const:MAX_RETRIES",
            "src/app.py#fn:run",
            "src/app.py#loose:after:fn:run"
        ]
    );
    let d = mask.outline("src").unwrap();
    assert_eq!(d.children.len(), 2);

    let map = mask.map(None, 1).unwrap();
    assert_eq!(map.dirs.len(), 1);
    assert_eq!(map.dirs[0].dir, "src/");
    assert_eq!(map.files.iter().map(|f| f.file.as_str()).collect::<Vec<_>>(), vec!["README.md"]);
    let app = map.dirs[0].files.iter().find(|f| f.file == "src/app.py").unwrap();
    assert_eq!(app.contains, vec!["const:MAX_RETRIES", "fn:run"]);
    // Depth 0 collapses dirs to a count instead of listing them.
    let shallow = mask.map(None, 0).unwrap();
    assert!(shallow.dirs[0].collapsed.as_deref().unwrap_or("").starts_with("2 files"));
}

/// Incremental-vs-rebuild parity on a real codebase. Mutates the directory
/// it is pointed at, so only ever run it on a scratch copy:
/// `SHARINGAN_PARITY_DIR=/tmp/copy cargo test --release -- --ignored parity`
#[test]
#[ignore]
fn parity_on_a_real_repo_copy() {
    let Ok(dir) = std::env::var("SHARINGAN_PARITY_DIR") else { return };
    let root = PathBuf::from(dir);
    let mut index = Index::build(&root).unwrap();
    let mut files: Vec<String> = index
        .graph
        .nodes()
        .filter(|n| n.kind == SymbolKind::File && n.lang != "text" && n.lang != "opaque")
        .map(|n| n.id.clone())
        .collect();
    files.sort();
    for (i, f) in files.iter().enumerate() {
        let path = root.join(f);
        if i % 13 == 0 {
            fs::remove_file(&path).unwrap();
        } else if i % 7 == 0 {
            let mut s = fs::read_to_string(&path).unwrap_or_default();
            s.push_str("\n\n");
            fs::write(&path, format!("// touched\n{s}")).unwrap();
        } else if i % 11 == 0 {
            let s = fs::read_to_string(&path).unwrap_or_default();
            let half = s.len() / 2;
            let cut = (0..=half).rev().find(|&k| s.is_char_boundary(k)).unwrap_or(0);
            fs::write(&path, &s[..cut]).unwrap();
        }
    }
    write(&root, "zz_new_dir/fresh.py", "import os\n\nX = 1\n");
    index.refresh(&root).unwrap();
    let fresh = Index::build(&root).unwrap();
    let (a, b) = (signature(&index), signature(&fresh));
    let missing: Vec<_> = b.1.iter().filter(|e| !a.1.contains(e)).take(10).collect();
    let extra: Vec<_> = a.1.iter().filter(|e| !b.1.contains(e)).take(10).collect();
    assert!(missing.is_empty() && extra.is_empty(), "missing {missing:#?}\nextra {extra:#?}");
    assert_eq!(a.0, b.0);
}

#[test]
fn names_short_hashes_edit_and_vendored_code() {
    let root = fixture("names");
    write(&root, "svc.py", "class Svc:\n    def go(self):\n        return 1\n\n    def stop(self):\n        return 2\n");
    write(&root, "other.py", "def go():\n    return 3\n");
    write(&root, "vendor/lib.py", "def unique_vendor_fn():\n    return 4\n");
    let mut mask = Mask::open(&root).unwrap();

    // Names resolve when unique, qualified names disambiguate, ambiguity lists ids.
    assert_eq!(mask.resolve("stop").unwrap(), "svc.py#class:Svc/method:stop");
    assert_eq!(mask.resolve("Svc.go").unwrap(), "svc.py#class:Svc/method:go");
    let err = mask.resolve("go").unwrap_err().to_string();
    assert!(err.contains("other.py#fn:go") && err.contains("svc.py#class:Svc/method:go"), "{err}");

    // Edit: exact find/replace, no hash needed, rejected when text is absent.
    mask.edit("Svc.stop", "return 2", "return 20", None).unwrap();
    assert!(fs::read_to_string(root.join("svc.py")).unwrap().contains("return 20"));
    assert!(mask.edit("Svc.stop", "return 99", "x", None).is_err());

    // A 12-char hash prefix is accepted; 4 chars is not.
    let v = mask.read("Svc.go").unwrap();
    assert!(mask.replace_body("Svc.go", "def go(self):\n        return 9", &v.content_hash[..4]).is_err());
    mask.replace_body("Svc.go", "def go(self):\n        return 9", &v.content_hash[..12]).unwrap();

    // Vendored code stays in the tree but is not indexed or searched.
    assert!(mask.search("unique_vendor_fn", 10).unwrap().is_empty());
    assert!(mask.read("vendor/lib.py#fn:unique_vendor_fn").is_err());
    assert!(mask.read("vendor/lib.py").is_ok());
}

#[test]
fn grep_names_owners_and_multi_edit_is_atomic() {
    let root = fixture("grep");
    write(&root, "a.py", "LIMIT = 60\n\ndef f():\n    return LIMIT\n");
    write(&root, "b.py", "from a import f\n\ndef g():\n    return f()\n");
    write(&root, "notes.md", "LIMIT is the cap\n");
    let mut mask = Mask::open(&root).unwrap();

    let (hits, total) = mask.grep(r"LIMIT", None, 10).unwrap();
    assert_eq!(total, 3);
    let owners: Vec<(&str, u32)> = hits.iter().map(|h| (h.id.as_str(), h.line)).collect();
    assert!(owners.contains(&("a.py#const:LIMIT", 1)), "{owners:?}");
    assert!(owners.contains(&("a.py#fn:f", 4)));
    assert!(owners.contains(&("notes.md", 1)));
    assert_eq!(mask.grep("LIMIT", Some("b.py"), 10).unwrap().1, 0);

    // Two files in one transaction.
    mask.edit_many(&[
        ("f".into(), "return LIMIT".into(), "return LIMIT * 2".into()),
        ("g".into(), "return f()".into(), "return f() + 1".into()),
    ])
    .unwrap();
    assert!(fs::read_to_string(root.join("a.py")).unwrap().contains("LIMIT * 2"));
    assert!(fs::read_to_string(root.join("b.py")).unwrap().contains("f() + 1"));

    // One bad edit (syntax error) rejects the whole batch; nothing is written.
    let before_a = fs::read_to_string(root.join("a.py")).unwrap();
    assert!(mask
        .edit_many(&[
            ("f".into(), "return LIMIT * 2".into(), "return 1".into()),
            ("g".into(), "return f() + 1".into(), "return (".into()),
        ])
        .is_err());
    assert_eq!(fs::read_to_string(root.join("a.py")).unwrap(), before_a);

    // One undo reverts the whole multi-file edit.
    mask.undo().unwrap();
    assert!(fs::read_to_string(root.join("b.py")).unwrap().contains("return f()\n"));
}

#[test]
fn warm_start_restores_every_body_exactly() {
    let root = fixture("bodies");
    write(&root, "app.py", APP_PY);
    write(&root, "web/x.ts", "import { a } from './a';\n/** doc */\nexport function f() { return a(); }\n");
    write(&root, "README.md", "# hi\n");
    write(&root, "p.html", "<html><body class=\"x\"></body></html>\n");
    let built = Index::build(&root).unwrap();
    built.save(&root).unwrap();
    let loaded = Index::load(&root).expect("snapshot loads");
    for n in built.graph.nodes() {
        let m = loaded.graph.node(&n.id).unwrap_or_else(|| panic!("{} missing", n.id));
        assert_eq!(m.body, n.body, "body of {}", n.id);
        assert_eq!(m.content_hash, n.content_hash, "hash of {}", n.id);
    }
    assert!(fs::metadata(root.join(".sharingan/index.json")).unwrap().len() > 0);
}

#[test]
fn rename_and_impact_verify_themselves() {
    let root = fixture("selfcheck");
    write(&root, "a.py", "class A:\n    def run(self):\n        return 1\n");
    write(&root, "b.py", "class B:\n    def run(self):\n        return 2\n");
    write(&root, "c.py", "def use(x):\n    return x.run()\n\ndef helper():\n    return 1\n\ndef caller():\n    return helper()\n");
    write(&root, "notes.md", "helper is documented here\n");
    let mut mask = Mask::open(&root).unwrap();

    // `x.run()` can't be typed: it's an unconfirmed caller of A.run, not hidden.
    let unconfirmed = mask.unconfirmed_callers("A.run").unwrap();
    assert_eq!(unconfirmed, vec![("c.py#fn:use".to_string(), 2)]);
    assert!(mask.unconfirmed_callers("helper").unwrap().is_empty());

    // Rename reports what still mentions the old name (here: the docs).
    let r = mask.rename("helper", "assist").unwrap();
    assert_eq!(r.remaining_total, 1);
    assert!(r.remaining[0].starts_with("notes.md L1"), "{:?}", r.remaining);
}

#[test]
fn edit_tolerates_crlf_and_fails_cheaply() {
    let root = fixture("crlf");
    write(&root, "w.py", "print('a')\r\nprint('b')\r\n\r\ndef f():\r\n    return 1\r\n");
    let mut mask = Mask::open(&root).unwrap();
    mask.edit("w.py#loose:top", "print('a')\nprint", "print('z')\nprint", None).unwrap();
    assert!(fs::read_to_string(root.join("w.py")).unwrap().starts_with("print('z')\r\nprint('b')"));
    // A trailing newline past the region's last line is forgiven.
    mask.edit("w.py#loose:top", "print('b')\n", "print('c')\n", None).unwrap();
    assert!(fs::read_to_string(root.join("w.py")).unwrap().contains("print('c')\r\n\r\ndef f"));
    let err = mask.edit("w.py#loose:top", "print('q')", "x", None).unwrap_err().to_string();
    assert!(err.contains("L1: print('z')") && !err.contains("return 1"), "{err}");
}

#[test]
fn definitions_that_used_to_be_missed_are_extracted() {
    let root = fixture("gaps");
    let files: &[(&str, &str)] = &[
        ("a.py", "MAX = 3\nhandler = lambda e: e\nclass Svc:\n    rate: int = 5\n    def run(self):\n        return 1\n"),
        ("b.ts", "export const API = 'x';\nconst obj = { method() { return 1; } };\nexport abstract class Animal { abstract speak(): void; static create() { return 1; } }\nnamespace NS { export function inNs() {} }\n"),
        ("c.rs", "pub static G: i32 = 1;\ntype Alias = u32;\nmacro_rules! m { () => {} }\nunion U { a: u32 }\nstruct W<T> { v: T }\nimpl<T> W<T> { fn get(&self) {} }\ntrait Shape { fn area(&self) -> f64; }\n"),
        ("d.go", "package main\nconst Pi = 3.14\nvar Global = 1\ntype ID int\ntype Box[T any] struct { v T }\nfunc (b *Box[T]) Get() T { return b.v }\n"),
        ("E.java", "@interface Ann {}\nrecord Pt(int x) { int sum() { return x; } }\n"),
        ("f.c", "#define SQUARE(x) ((x)*(x))\n#define MAXV 10\nstatic int counter = 0;\nint **pp(void) { return 0; }\n"),
        ("g.css", ".card .title { x: 1; }\n:root { --x: 1; }\n.btn, .primary { color: red; }\n"),
    ];
    for (f, src) in files {
        write(&root, f, src);
    }
    let index = Index::build(&root).unwrap();
    for id in [
        "a.py#const:MAX", "a.py#fn:handler", "a.py#class:Svc/const:rate",
        "b.ts#const:API", "b.ts#const:obj", "b.ts#class:Animal/method:speak", "b.ts#class:Animal/method:create", "b.ts#mod:NS/fn:inNs",
        "c.rs#const:G", "c.rs#type:Alias", "c.rs#fn:m", "c.rs#union:U", "c.rs#impl:W/method:get", "c.rs#trait:Shape/method:area",
        "d.go#const:Pi", "d.go#const:Global", "d.go#type:ID", "d.go#struct:Box", "d.go#struct:Box/method:Get",
        "E.java#iface:Ann", "E.java#class:Pt/method:sum",
        "f.c#fn:SQUARE", "f.c#const:MAXV", "f.c#const:counter", "f.c#fn:pp",
        "g.css#rule:card", "g.css#rule::root", "g.css#rule:btn",
    ] {
        assert!(index.graph.node(id).is_some(), "missing {id}");
    }
    // An object literal's method is part of its const, not a stray method.
    assert!(index.graph.node("b.ts#method:method").is_none());
    assert_full_coverage(&root, &index);
}

#[test]
fn init_is_idempotent_and_stats_reads_the_log() {
    let root = fixture("init");
    write(&root, ".mcp.json", "{\"mcpServers\": {\"other\": {\"command\": \"x\"}}}");
    write(&root, "CLAUDE.md", "# Project\n");
    sharingan::usage::init(&root, true, true).unwrap();
    sharingan::usage::init(&root, true, true).unwrap();
    let cfg: serde_json::Value = serde_json::from_str(&fs::read_to_string(root.join(".mcp.json")).unwrap()).unwrap();
    assert!(cfg["mcpServers"]["other"].is_object(), "existing servers are kept");
    assert_eq!(cfg["mcpServers"]["sharingan"]["args"][0], "serve");
    let md = fs::read_to_string(root.join("CLAUDE.md")).unwrap();
    assert!(md.starts_with("# Project") && md.matches("sharingan:start").count() == 1);
    assert_eq!(fs::read_to_string(root.join(".gitignore")).unwrap(), ".sharingan/\n");

    sharingan::usage::log(&root, "read", 400, 5, true, Some(8000));
    sharingan::usage::log(&root, "grep", 100, 3, true, None);
    let s = sharingan::usage::stats(&root).unwrap();
    assert!(s.contains("total: 2 calls, ~125 tokens"), "{s}");
    assert!(s.contains("~100 tokens returned vs ~2000 tokens"), "{s}");
}

#[test]
fn changes_path_and_file_addressed_edit() {
    let root = fixture("changes");
    write(&root, "lib.py", "def core(a):\n    return a\n\ndef mid(x):\n    return core(x)\n");
    write(&root, "app.py", "from lib import mid\n\ndef top():\n    return mid(1)\n");
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base"]);
    let mut mask = Mask::open(&root).unwrap();

    // path: shortest certain call chain
    let chain = mask.path("top", "core").unwrap();
    let ids: Vec<&str> = chain.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, vec!["app.py#fn:top", "lib.py#fn:mid", "lib.py#fn:core"]);
    // each hop carries the call expression as evidence
    assert_eq!(chain[2].1.as_ref().unwrap().text, "return core(x)");

    // file-addressed edit finds the owning node from the text
    assert_eq!(mask.owner_of_text("lib.py", "return core(x)").unwrap(), "lib.py#fn:mid");

    // an uncommitted signature change: core flagged, its callers listed
    fs::write(root.join("lib.py"), "def core(a, b):\n    return a\n\ndef mid(x):\n    return core(x)\n").unwrap();
    let c = mask.changes(None, 2).unwrap();
    assert_eq!(c.changed.len(), 1);
    assert_eq!(c.changed[0].id, "lib.py#fn:core");
    assert!(c.changed[0].signature_changed);
    assert_eq!(c.sites.len(), 1);
    assert_eq!((c.sites[0].caller.as_str(), c.sites[0].line), ("lib.py#fn:mid", 5));
    let affected: Vec<&str> = c.affected.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(affected, vec!["lib.py#fn:mid", "app.py#fn:top"]);

    // a body-only change is not a signature change
    fs::write(root.join("lib.py"), "def core(a):\n    return a + 1\n\ndef mid(x):\n    return core(x)\n").unwrap();
    assert!(!mask.changes(None, 1).unwrap().changed[0].signature_changed);
}

#[test]
fn changes_includes_staged_edits() {
    let root = fixture("changes-staged");
    write(&root, "lib.py", "def core(a):\n    return a\n");
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(&root).output().unwrap();
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-qm", "base"]);
    fs::write(root.join("lib.py"), "def core(a, b):\n    return a\n").unwrap();
    git(&["add", "lib.py"]);
    let mut mask = Mask::open(&root).unwrap();
    let c = mask.changes(None, 1).unwrap();
    assert_eq!(c.changed.len(), 1, "a staged change must be reported");
    assert!(c.changed[0].signature_changed);
}
