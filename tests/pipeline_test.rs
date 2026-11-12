//! End-to-end tests of the indexing algorithm against real files on disk.
//! Each test builds a tiny fixture repo in a unique temp dir, runs the full
//! pipeline, and asserts on the resulting graph.

use std::fs;
use std::path::{Path, PathBuf};

use sharingan::{EdgeKind, Index};

/// Fresh, unique fixture dir per test (tests run in parallel).
fn fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("sharingan-tests")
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

#[test]
fn cross_file_import_resolves() {
    let root = fixture("xfile");
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "b.py",
        "from a import helper\n\ndef caller():\n    return helper()\n",
    );

    let index = Index::build(&root).unwrap();

    let helper = "a.py#fn:helper";
    let caller = "b.py#fn:caller";
    assert!(index.graph.node(helper).is_some(), "helper node missing");
    assert!(index.graph.node(caller).is_some(), "caller node missing");

    let edges = index.graph.out_edges(caller);
    let call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .expect("caller should have a CALLS edge");
    assert_eq!(call.to, helper);

    // Blast radius must see it from the callee side.
    let impact = index.graph.impact(helper, 3);
    assert!(impact.iter().any(|h| h.id == caller));
}

#[test]
fn external_imports_produce_no_fake_edges() {
    let root = fixture("external");
    write(
        &root,
        "c.py",
        "from os.path import join\n\ndef run():\n    return join('x', 'y')\n",
    );
    // A same-named decoy elsewhere in the repo: naive name-matching would link
    // run() → d.py#fn:join. The import says os.path — we must refuse instead.
    write(&root, "d.py", "def join(a, b):\n    return a + b\n");

    let index = Index::build(&root).unwrap();
    let run_edges = index.graph.out_edges("c.py#fn:run");
    assert!(
        run_edges.iter().all(|e| e.kind != EdgeKind::Calls),
        "a stdlib call must not be linked to anything in the repo"
    );
}

#[test]
fn ids_are_stable_across_body_edits_and_shifts() {
    let root = fixture("stable-ids");
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "b.py",
        "from a import helper\n\ndef caller():\n    return helper()\n",
    );

    let mut index = Index::build(&root).unwrap();
    let before = index.graph.node("a.py#fn:helper").unwrap().content_hash;

    // Insert a new function ABOVE helper and change helper's body: every byte
    // range in the file shifts, the body changes — the id must not.
    write(
        &root,
        "a.py",
        "def newcomer():\n    return 0\n\ndef helper():\n    return 999\n",
    );
    let (changed, deleted) = index.refresh(&root).unwrap();
    assert_eq!((changed, deleted), (1, 0));

    let node = index
        .graph
        .node("a.py#fn:helper")
        .expect("helper id must survive the edit");
    assert_ne!(node.content_hash, before, "content hash should change");

    // And the incoming edge from b.py must still be there, pointing at the
    // same stable id — b.py itself was never touched.
    let impact = index.graph.impact("a.py#fn:helper", 2);
    assert!(impact.iter().any(|h| h.id == "b.py#fn:caller"));
}

#[test]
fn incremental_update_rewires_and_removes_edges() {
    let root = fixture("rewire");
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "b.py",
        "from a import helper\n\ndef caller():\n    return helper()\n",
    );

    let mut index = Index::build(&root).unwrap();
    assert!(index
        .graph
        .impact("a.py#fn:helper", 2)
        .iter()
        .any(|h| h.id == "b.py#fn:caller"));

    // Rename helper → helper2 in a.py only. The old edge must disappear even
    // though b.py itself never changed (its callee's definition set did).
    write(&root, "a.py", "def helper2():\n    return 1\n");
    index.refresh(&root).unwrap();
    assert!(index.graph.node("a.py#fn:helper").is_none());
    let caller_edges = index.graph.out_edges("b.py#fn:caller");
    assert!(
        caller_edges.iter().all(|e| e.kind != EdgeKind::Calls),
        "edge to the removed symbol must be gone"
    );

    // Now update b.py to call helper2 — the edge should rewire.
    write(
        &root,
        "b.py",
        "from a import helper2\n\ndef caller():\n    return helper2()\n",
    );
    index.refresh(&root).unwrap();
    let caller_edges = index.graph.out_edges("b.py#fn:caller");
    let call = caller_edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .expect("rewired edge missing");
    assert_eq!(call.to, "a.py#fn:helper2");
}

#[test]
fn typescript_relative_import_and_methods() {
    let root = fixture("ts");
    write(
        &root,
        "src/lib/util.ts",
        "export function greet(name: string): string {\n  return `hi ${name}`;\n}\n",
    );
    write(
        &root,
        "src/app/main.ts",
        "import { greet } from '../lib/util';\n\nexport class App {\n  run(): string {\n    return greet('x');\n  }\n}\n",
    );

    let index = Index::build(&root).unwrap();

    let run_id = "src/app/main.ts#class:App/method:run";
    assert!(index.graph.node(run_id).is_some(), "method id wrong or missing");

    let edges = index.graph.out_edges(run_id);
    let call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .expect("run() should call greet");
    assert_eq!(call.to, "src/lib/util.ts#fn:greet");
}

#[test]
fn self_calls_resolve_to_own_class_not_decoys() {
    let root = fixture("selfcall");
    write(
        &root,
        "svc.py",
        "class Service:\n    def run(self):\n        return self.step()\n\n    def step(self):\n        return 1\n",
    );
    // A decoy `step` that bare name-matching would happily link to.
    write(&root, "decoy.py", "def step():\n    return 999\n");

    let index = Index::build(&root).unwrap();
    let run_id = "svc.py#class:Service/method:run";
    let edges = index.graph.out_edges(run_id);
    let call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .expect("run should call step");
    assert_eq!(
        call.to, "svc.py#class:Service/method:step",
        "self.step() must hit the class's own method, not the decoy"
    );
}

#[test]
fn constructor_bound_receiver_resolves_to_class_method() {
    let root = fixture("ctor");
    write(
        &root,
        "models.py",
        "class User:\n    def save(self):\n        return 'saved'\n",
    );
    write(&root, "decoy.py", "def save():\n    return 'wrong'\n");
    write(
        &root,
        "app.py",
        "from models import User\n\ndef register():\n    u = User()\n    return u.save()\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("app.py#fn:register");
    let save_call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls && e.to.contains("save"))
        .expect("register should call save");
    assert_eq!(
        save_call.to, "models.py#class:User/method:save",
        "u.save() must follow the constructor binding, not the decoy"
    );
}

#[test]
fn inheritance_edges_and_dispatch_aware_impact() {
    let root = fixture("dispatch");
    write(
        &root,
        "animal.py",
        "class Animal:\n    def speak(self):\n        return '...'\n",
    );
    write(
        &root,
        "dog.py",
        "from animal import Animal\n\nclass Dog(Animal):\n    def speak(self):\n        return 'woof'\n",
    );
    // `a: Animal` is a typed receiver — the call resolves with certainty to
    // Animal's own method chain, not a guess between Animal.speak and
    // Dog.speak (an untyped `a.speak()` would be genuinely ambiguous between
    // the two and must refuse rather than pick one by tie-break).
    write(
        &root,
        "main.py",
        "from animal import Animal\n\ndef narrate(a: Animal):\n    return a.speak()\n",
    );

    let index = Index::build(&root).unwrap();

    // EXTENDS edge, resolved through the import.
    let dog_edges = index.graph.out_edges("dog.py#class:Dog");
    assert!(
        dog_edges
            .iter()
            .any(|e| e.kind == EdgeKind::Extends && e.to == "animal.py#class:Animal"),
        "Dog must EXTENDS Animal across files"
    );

    // OVERRIDES edge between the two speak methods.
    let speak_edges = index.graph.out_edges("dog.py#class:Dog/method:speak");
    assert!(
        speak_edges
            .iter()
            .any(|e| e.kind == EdgeKind::Overrides
                && e.to == "animal.py#class:Animal/method:speak"),
        "Dog.speak must OVERRIDES Animal.speak"
    );

    // Dispatch-aware blast radius: changing Dog.speak must reach narrate()
    // even though narrate's call edge points at a `speak` method it found by
    // name — the OVERRIDES link carries the impact across dispatch.
    let impact = index.graph.impact("dog.py#class:Dog/method:speak", 4);
    assert!(
        impact.iter().any(|h| h.id == "main.py#fn:narrate"),
        "changing an override must reach callers of the base method"
    );
}

#[test]
fn untyped_ambiguous_method_name_refuses_rather_than_guesses() {
    let root = fixture("ambiguous-method");
    write(&root, "animal.py", "class Animal:\n    def speak(self):\n        return '...'\n");
    write(
        &root,
        "dog.py",
        "from animal import Animal\n\nclass Dog(Animal):\n    def speak(self):\n        return 'woof'\n",
    );
    // `a` has no type annotation — nothing says whether this is an Animal or
    // a Dog, and both define `speak`. There must be no edge at all, not a
    // tie-broken guess at one of them.
    write(&root, "main.py", "def narrate(a):\n    return a.speak()\n");

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("main.py#fn:narrate");
    assert!(
        edges.iter().all(|e| e.kind != EdgeKind::Calls),
        "an untyped receiver with two same-named candidates must refuse, not guess"
    );
}

#[test]
fn typed_parameter_types_the_receiver() {
    let root = fixture("typedparam");
    write(
        &root,
        "models.py",
        "class User:\n    def save(self):\n        return 'saved'\n",
    );
    write(&root, "decoy.py", "def save():\n    return 'wrong'\n");
    write(
        &root,
        "app.py",
        "from models import User\n\ndef persist(u: User):\n    return u.save()\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("app.py#fn:persist");
    let call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls && e.to.contains("save"))
        .expect("persist should call save");
    assert_eq!(
        call.to, "models.py#class:User/method:save",
        "the parameter annotation must type the receiver"
    );
}

#[test]
fn constructor_typed_field_resolves_self_attribute_calls() {
    let root = fixture("selffield");
    write(
        &root,
        "repo.py",
        "class UserRepo:\n    def find(self):\n        return []\n",
    );
    write(
        &root,
        "svc.py",
        "from repo import UserRepo\n\nclass Service:\n    def __init__(self):\n        self.repo = UserRepo()\n\n    def go(self):\n        return self.repo.find()\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("svc.py#class:Service/method:go");
    let call = edges
        .iter()
        .find(|e| e.kind == EdgeKind::Calls)
        .expect("go should call find");
    assert_eq!(call.to, "repo.py#class:UserRepo/method:find");
}

#[test]
fn aliased_imports_resolve_to_the_original() {
    let root = fixture("alias");
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "b.py",
        "from a import helper as h\n\ndef caller():\n    return h()\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("b.py#fn:caller");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("edge");
    assert_eq!(call.to, "a.py#fn:helper");
}

#[test]
fn python_relative_imports_resolve() {
    let root = fixture("relimport");
    write(&root, "pkg/a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "pkg/b.py",
        "from .a import helper\n\ndef caller():\n    return helper()\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("pkg/b.py#fn:caller");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("edge");
    assert_eq!(call.to, "pkg/a.py#fn:helper");
}

#[test]
fn barrel_reexports_are_followed() {
    let root = fixture("barrel");
    write(
        &root,
        "lib/util.ts",
        "export function greet(name: string): string {\n  return name;\n}\n",
    );
    write(&root, "lib/index.ts", "export { greet } from './util';\n");
    write(
        &root,
        "app/main.ts",
        "import { greet } from '../lib';\n\nexport function run(): string {\n  return greet('x');\n}\n",
    );

    let index = Index::build(&root).unwrap();
    let edges = index.graph.out_edges("app/main.ts#fn:run");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("edge");
    assert_eq!(
        call.to, "lib/util.ts#fn:greet",
        "the barrel index.ts must be chased to the real definition"
    );
}

#[test]
fn rust_impl_methods_nest_and_self_calls_resolve() {
    let root = fixture("rustimpl");
    write(
        &root,
        "t.rs",
        "struct Foo;\n\nimpl Foo {\n    fn go(&self) -> u32 {\n        self.step()\n    }\n\n    fn step(&self) -> u32 {\n        1\n    }\n}\n",
    );

    let index = Index::build(&root).unwrap();
    assert!(
        index.graph.node("t.rs#impl:Foo/method:go").is_some(),
        "impl methods must nest under impl:Foo"
    );
    let edges = index.graph.out_edges("t.rs#impl:Foo/method:go");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("self call edge");
    assert_eq!(call.to, "t.rs#impl:Foo/method:step");
}

#[test]
fn go_methods_nest_under_receiver_and_package_calls_resolve() {
    let root = fixture("golang");
    write(
        &root,
        "srv.go",
        "package main\n\ntype Server struct{}\n\nfunc (s *Server) Start() int {\n\treturn s.step()\n}\n\nfunc (s *Server) step() int {\n\treturn 1\n}\n",
    );
    write(
        &root,
        "util/helper.go",
        "package util\n\nfunc Helper() int {\n\treturn 7\n}\n",
    );
    write(
        &root,
        "main.go",
        "package main\n\nimport \"example.com/app/util\"\n\nfunc run() int {\n\treturn util.Helper()\n}\n",
    );

    let index = Index::build(&root).unwrap();

    // Methods nest under the receiver type even without lexical nesting.
    assert!(
        index.graph.node("srv.go#struct:Server/method:Start").is_some(),
        "go method must nest under its receiver type"
    );

    // s.step(): the receiver parameter types `s` as Server.
    let edges = index.graph.out_edges("srv.go#struct:Server/method:Start");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("s.step() edge");
    assert_eq!(call.to, "srv.go#struct:Server/method:step");

    // util.Helper(): package-qualified call through the import.
    let edges = index.graph.out_edges("main.go#fn:run");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("util.Helper() edge");
    assert_eq!(call.to, "util/helper.go#fn:Helper");
}

#[test]
fn java_typed_fields_and_implicit_this_resolve() {
    let root = fixture("java");
    write(
        &root,
        "UserRepo.java",
        "class UserRepo {\n    int find() {\n        return 1;\n    }\n}\n",
    );
    write(
        &root,
        "Service.java",
        "class Service {\n    UserRepo repo;\n\n    int go() {\n        return repo.find();\n    }\n\n    int helper() {\n        return go();\n    }\n}\n",
    );

    let index = Index::build(&root).unwrap();

    // Field type + bare field access: repo.find() → UserRepo.find.
    let edges = index.graph.out_edges("Service.java#class:Service/method:go");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("repo.find() edge");
    assert_eq!(call.to, "UserRepo.java#class:UserRepo/method:find");

    // Implicit this: helper() calls go() with no receiver written.
    let edges = index.graph.out_edges("Service.java#class:Service/method:helper");
    let call = edges.iter().find(|e| e.kind == EdgeKind::Calls).expect("implicit-this edge");
    assert_eq!(call.to, "Service.java#class:Service/method:go");
}

#[test]
fn snapshot_roundtrip_preserves_the_graph() {
    let root = fixture("snapshot");
    write(&root, "a.py", "def helper():\n    return 1\n");
    write(
        &root,
        "b.py",
        "from a import helper\n\ndef caller():\n    return helper()\n",
    );

    let built = Index::build(&root).unwrap();
    let (nodes, edges) = (built.graph.node_count(), built.graph.edge_count());
    built.save(&root).unwrap();

    let mut loaded = Index::load(&root).expect("snapshot must load");
    assert_eq!(loaded.graph.node_count(), nodes);
    assert_eq!(loaded.graph.edge_count(), edges);

    // A no-op refresh over the warm index touches nothing (mtime fast-path).
    let (changed, deleted) = loaded.refresh(&root).unwrap();
    assert_eq!((changed, deleted), (0, 0));

    // And the loaded index still answers structural questions.
    assert!(loaded
        .graph
        .impact("a.py#fn:helper", 2)
        .iter()
        .any(|h| h.id == "b.py#fn:caller"));
}

#[test]
fn unchanged_files_are_skipped_on_refresh() {
    let root = fixture("noop");
    write(&root, "a.py", "def helper():\n    return 1\n");
    let mut index = Index::build(&root).unwrap();
    let (changed, deleted) = index.refresh(&root).unwrap();
    assert_eq!((changed, deleted), (0, 0), "no-op refresh must touch nothing");
}

#[test]
fn c_functions_are_extracted_and_calls_resolve() {
    let root = fixture("c-basic");
    write(
        &root,
        "util.c",
        "int add(int a, int b) {\n    return a + b;\n}\n\nint helper(void) {\n    return add(1, 2);\n}\n",
    );
    write(
        &root,
        "point.c",
        "struct Point {\n    int x;\n    int y;\n};\n\nenum Color {\n    RED,\n    BLUE\n};\n",
    );

    let index = Index::build(&root).unwrap();
    assert!(index.graph.node("util.c#fn:add").is_some());
    assert!(index.graph.node("util.c#fn:helper").is_some());
    assert!(index.graph.node("point.c#struct:Point").is_some());
    assert!(index.graph.node("point.c#enum:Color").is_some());

    let hits = index.graph.impact("util.c#fn:add", 2);
    assert!(
        hits.iter().any(|h| h.id == "util.c#fn:helper"),
        "helper() calling add() must resolve"
    );
}

#[test]
fn css_rules_are_extracted_by_selector() {
    let root = fixture("css-basic");
    write(
        &root,
        "app.css",
        ".btn {\n    color: red;\n}\n\n#header {\n    height: 40px;\n}\n",
    );

    let index = Index::build(&root).unwrap();
    assert!(index.graph.node("app.css#rule:btn").is_some());
    assert!(index.graph.node("app.css#rule:header").is_some());
}

#[test]
fn html_is_one_page_node_linked_to_its_css_and_js() {
    let root = fixture("html-basic");
    write(
        &root,
        "index.html",
        "<html>\n  <body>\n    <div class=\"nav\" id=\"header\">\n      <button onclick=\"handleClick()\">Go</button>\n    </div>\n  </body>\n</html>\n",
    );
    write(&root, "styles.css", ".nav {\n    color: red;\n}\n\n#header {\n    height: 40px;\n}\n");
    write(&root, "app.js", "function handleClick() {\n    return 1;\n}\n");

    let index = Index::build(&root).unwrap();

    // One node for the whole page — not one per element.
    let page = index.graph.node("index.html#mod:index").expect("page node must exist");
    assert_eq!(index.graph.nodes().filter(|n| n.file == "index.html").count(), 1);

    // The page references both the class and the id selector used in it.
    let out = index.graph.out_edges(&page.id);
    assert!(
        out.iter().any(|e| e.kind == EdgeKind::Imports && e.to == "styles.css#rule:nav"),
        "page must link to the .nav rule it uses"
    );
    assert!(
        out.iter().any(|e| e.kind == EdgeKind::Imports && e.to == "styles.css#rule:header"),
        "page must link to the #header rule it uses"
    );

    // The inline onclick handler resolves as a real call — same machinery as
    // any other call in the codebase.
    assert!(
        out.iter().any(|e| e.kind == EdgeKind::Calls && e.to == "app.js#fn:handleClick"),
        "onclick=\"handleClick()\" must resolve to the real JS function"
    );
}

#[test]
fn html_style_links_update_incrementally_when_css_changes() {
    let root = fixture("html-incremental");
    write(&root, "index.html", "<div class=\"btn\">Go</div>\n");
    write(&root, "styles.css", "body {\n    margin: 0;\n}\n");

    let mut index = Index::build(&root).unwrap();
    let page = "index.html#mod:index";
    assert!(
        index.graph.out_edges(page).iter().all(|e| e.to != "styles.css#rule:btn"),
        ".btn doesn't exist yet — no edge should exist"
    );

    // The rule shows up later — a realistic edit order (markup before CSS).
    write(&root, "styles.css", "body {\n    margin: 0;\n}\n\n.btn {\n    color: green;\n}\n");
    index.update(&root, &["styles.css".to_string()], &[]).unwrap();

    assert!(
        index
            .graph
            .out_edges(page)
            .iter()
            .any(|e| e.kind == EdgeKind::Imports && e.to == "styles.css#rule:btn"),
        "adding the .btn rule must re-link the page that already referenced it"
    );

    // And removing it again must drop the edge, not leave it dangling.
    write(&root, "styles.css", "body {\n    margin: 0;\n}\n");
    index.update(&root, &["styles.css".to_string()], &[]).unwrap();
    assert!(
        index.graph.out_edges(page).iter().all(|e| e.to != "styles.css#rule:btn"),
        "removing the rule must drop the stale edge"
    );
}

#[test]
fn css_rule_names_never_leak_into_unrelated_code_calls() {
    // A C function and a CSS rule can legally share a name — they must never
    // resolve to each other just because both exist somewhere in the repo.
    let root = fixture("no-cross-lang-leak");
    write(&root, "styles.css", ".submit {\n    color: blue;\n}\n");
    write(
        &root,
        "main.c",
        "int submit(int x) {\n    return x;\n}\n\nint run(void) {\n    return submit(1);\n}\n",
    );

    let index = Index::build(&root).unwrap();
    let hits = index.graph.impact("main.c#fn:submit", 2);
    assert!(
        hits.iter().any(|h| h.id == "main.c#fn:run"),
        "the real same-language caller must still resolve"
    );
    assert!(
        index
            .graph
            .edges()
            .all(|e| !(e.kind == EdgeKind::Calls && e.to == "styles.css#rule:submit")),
        "a CSS rule must never be treated as a call target"
    );
}

#[test]
fn tsx_files_parse_jsx_without_syntax_errors() {
    // .tsx needs the TSX grammar, not plain TypeScript — JSX markup is a
    // syntax error under the plain grammar. This is exactly the condition
    // the write-path's pre-write syntax guard checks, so getting this wrong
    // would make every valid React component look "broken" to `replace_body`.
    let lang = sharingan::lang::detect(Path::new("Button.tsx")).expect("tsx must be recognized");
    assert_eq!(lang.name, "tsx");

    let source = "export function Button({ label }: { label: string }) {\n  return <button className=\"btn\">{label}</button>;\n}\n";
    let tree = sharingan::parse::parse(lang, source).expect("grammar must initialize");
    assert!(
        !tree.root_node().has_error(),
        "valid JSX must not be reported as a syntax error"
    );

    let root = fixture("tsx-basic");
    write(&root, "Button.tsx", source);
    let index = Index::build(&root).unwrap();
    assert!(index.graph.node("Button.tsx#fn:Button").is_some());
}
