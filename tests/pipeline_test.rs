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
    // A same-named function elsewhere in the repo. The import says os.path,
    // so run() must not be linked to d.py#fn:join.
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

    // Insert a new function above helper and change helper's body: byte
    // ranges and the body change, the id does not.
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

    // The incoming edge from the unchanged b.py still points at the same id.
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

    // Rename helper → helper2 in a.py only. The old edge from b.py disappears
    // even though b.py did not change.
    write(&root, "a.py", "def helper2():\n    return 1\n");
    index.refresh(&root).unwrap();
    assert!(index.graph.node("a.py#fn:helper").is_none());
    let caller_edges = index.graph.out_edges("b.py#fn:caller");
    assert!(
        caller_edges.iter().all(|e| e.kind != EdgeKind::Calls),
        "edge to the removed symbol must be gone"
    );

    // Update b.py to call helper2; the edge points to the new name.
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
    // Another `step` that must not be linked by name alone.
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
    // `a: Animal` is a typed receiver, so the call resolves to Animal.speak.
    // (An untyped `a.speak()` is ambiguous and gets no edge.)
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

    // Blast radius follows dispatch: changing Dog.speak reaches narrate()
    // through the OVERRIDES edge, though narrate's call edge points at
    // Animal.speak.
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
    // `a` has no type annotation and both Animal and Dog define `speak`, so
    // there is no edge.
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

    // One node for the whole page, not one per element.
    let page = index.graph.node("index.html#mod:index").expect("page node must exist");
    assert_eq!(
        index.graph.nodes().filter(|n| n.file == "index.html" && !n.kind.is_skeleton()).count(),
        1
    );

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

    // The inline onclick handler resolves as a call edge.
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

    // The CSS rule is added after the markup.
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

    // Removing the rule drops the edge.
    write(&root, "styles.css", "body {\n    margin: 0;\n}\n");
    index.update(&root, &["styles.css".to_string()], &[]).unwrap();
    assert!(
        index.graph.out_edges(page).iter().all(|e| e.to != "styles.css#rule:btn"),
        "removing the rule must drop the stale edge"
    );
}

#[test]
fn css_rule_names_never_leak_into_unrelated_code_calls() {
    // A C function and a CSS rule with the same name never resolve to each
    // other.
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
    // .tsx uses the TSX grammar; JSX is a syntax error under plain TypeScript,
    // and the pre-write syntax check in `replace_body` would reject it.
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

// ---------------------------------------------------------------------------
// Receiver typing: scope, shadowing, return types, ORM lookups, field chains
// ---------------------------------------------------------------------------

fn calls_from(index: &Index, from: &str) -> Vec<String> {
    let mut v: Vec<String> = index
        .graph
        .out_edges(from)
        .iter()
        .filter(|e| e.kind == EdgeKind::Calls)
        .map(|e| e.to.clone())
        .collect();
    v.sort();
    v
}

#[test]
fn a_binding_never_leaks_into_another_function() {
    let root = fixture("bind-scope");
    write(
        &root,
        "m.py",
        "class Repo:\n    def save(self):\n        return 1\n\ndef a():\n    r = Repo()\n    return r.save()\n\ndef b(r):\n    return r.save()\n",
    );
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "m.py#fn:a"), vec!["m.py#class:Repo", "m.py#class:Repo/method:save"]);
    assert!(calls_from(&index, "m.py#fn:b").is_empty(), "b's parameter is untyped; a's binding must not apply");
}

#[test]
fn reassignment_clears_or_replaces_a_type() {
    let root = fixture("bind-shadow");
    write(
        &root,
        "m.py",
        "class Repo:\n    def save(self):\n        return 1\n\nclass Cache:\n    def save(self):\n        return 2\n\ndef load():\n    return {}\n\ndef f():\n    x = Repo()\n    x = load()\n    return x.save()\n\ndef g():\n    x = Repo()\n    x = Cache()\n    return x.save()\n",
    );
    let index = Index::build(&root).unwrap();
    assert!(!calls_from(&index, "m.py#fn:f").iter().any(|c| c.ends_with("method:save")), "x was reassigned to an untyped value");
    assert!(calls_from(&index, "m.py#fn:g").contains(&"m.py#class:Cache/method:save".to_string()));
}

#[test]
fn declared_return_types_and_orm_lookups_type_a_variable() {
    let root = fixture("bind-returns");
    write(
        &root,
        "models.py",
        "class User:\n    def greet(self):\n        return 'hi'\n\ndef find_user(uid) -> 'User':\n    return None\n\ndef maybe_user() -> Optional[User]:\n    return None\n",
    );
    write(
        &root,
        "app.py",
        "from models import User, find_user, maybe_user\n\ndef a():\n    u = find_user(1)\n    return u.greet()\n\ndef b():\n    u = User.query.filter_by(name='x').first()\n    return u.greet()\n\ndef c():\n    u = maybe_user()\n    return u.greet()\n\ndef d():\n    u = db.session.get(User, 3)\n    return u.greet()\n",
    );
    let index = Index::build(&root).unwrap();
    for f in ["a", "b", "c", "d"] {
        assert!(
            calls_from(&index, &format!("app.py#fn:{f}")).contains(&"models.py#class:User/method:greet".to_string()),
            "{f} should reach User.greet"
        );
    }
}

#[test]
fn field_chains_and_self_returning_constructors_resolve_in_rust() {
    let root = fixture("bind-chain");
    write(
        &root,
        "src/graph.rs",
        "pub struct Graph { n: u32 }\nimpl Graph {\n    pub fn node(&self) -> u32 { self.n }\n}\n",
    );
    write(
        &root,
        "src/index.rs",
        "use crate::graph::Graph;\npub struct Index { pub graph: Graph }\nimpl Index {\n    pub fn open() -> Result<Self, String> { Err(String::new()) }\n}\n",
    );
    write(
        &root,
        "src/mask.rs",
        "use crate::index::Index;\npub struct Mask { index: Index }\nimpl Mask {\n    fn peek(&self) -> u32 { self.index.graph.node() }\n}\nfn boot() -> u32 {\n    let i = Index::open().unwrap_or_else(|_| panic!());\n    let j = Index::open()?;\n    j.graph.node()\n}\n",
    );
    let index = Index::build(&root).unwrap();
    assert!(calls_from(&index, "src/mask.rs#impl:Mask/method:peek").contains(&"src/graph.rs#impl:Graph/method:node".to_string()));
    assert!(calls_from(&index, "src/mask.rs#fn:boot").contains(&"src/graph.rs#impl:Graph/method:node".to_string()));
}

#[test]
fn submodule_imported_from_a_package_resolves() {
    let root = fixture("submodule-import");
    write(&root, "pkg/__init__.py", "");
    write(&root, "pkg/utils/__init__.py", "");
    write(&root, "pkg/utils/email.py", "def verify(addr):\n    return addr\n");
    write(&root, "pkg/auth.py", "from pkg.utils import email\n\ndef register():\n    return email.verify('a')\n");
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "pkg/auth.py#fn:register"), vec!["pkg/utils/email.py#fn:verify"]);
}

// ---------------------------------------------------------------------------
// Refusals: shapes where the only available answer would be a guess
// ---------------------------------------------------------------------------

#[test]
fn bare_calls_never_resolve_to_methods() {
    let root = fixture("bare-not-method");
    write(
        &root,
        "store.py",
        "class File:\n    def open(self, path):\n        return path\n\ndef load(path):\n    with open(path) as fh:\n        return fh.read()\n",
    );
    // `Type::f()` in Rust is a call on the type, not a bare call.
    write(
        &root,
        "src/lib.rs",
        "pub struct Foo;\nimpl Foo {\n    pub fn new() -> Foo { Foo }\n    pub fn again() -> Foo { Self::new() }\n}\npub fn make() -> Foo { Foo::new() }\n",
    );
    let index = Index::build(&root).unwrap();
    assert!(calls_from(&index, "store.py#fn:load").is_empty(), "builtin open() must not link to File.open");
    assert_eq!(calls_from(&index, "src/lib.rs#fn:make"), vec!["src/lib.rs#impl:Foo/method:new"]);
    assert_eq!(calls_from(&index, "src/lib.rs#impl:Foo/method:again"), vec!["src/lib.rs#impl:Foo/method:new"]);
}

#[test]
fn python_absolute_imports_are_anchored_at_source_roots() {
    let root = fixture("py-roots");
    // A nested file named like a stdlib module is not `import json`.
    write(&root, "app/json.py", "def dumps(x):\n    return str(x)\n");
    write(&root, "main.py", "import json\n\ndef run(x):\n    return json.dumps(x)\n");
    // A package under Lib/ still resolves from inside the package.
    write(&root, "Lib/email/__init__.py", "");
    write(&root, "Lib/email/utils.py", "def f():\n    return 1\n");
    write(&root, "Lib/email/message.py", "from email import utils\n\ndef g():\n    return utils.f()\n");
    // src layout: tests import the package by its top-level name.
    write(&root, "src/shop/__init__.py", "");
    write(&root, "src/shop/cart.py", "def total():\n    return 0\n");
    write(&root, "tests/test_cart.py", "from shop.cart import total\n\ndef test_total():\n    return total()\n");
    let index = Index::build(&root).unwrap();
    assert!(calls_from(&index, "main.py#fn:run").is_empty(), "json.dumps must not link to app/json.py");
    assert_eq!(calls_from(&index, "Lib/email/message.py#fn:g"), vec!["Lib/email/utils.py#fn:f"]);
    assert_eq!(calls_from(&index, "tests/test_cart.py#fn:test_total"), vec!["src/shop/cart.py#fn:total"]);
}

#[test]
fn self_field_bindings_stay_in_their_own_class() {
    let root = fixture("self-field-class");
    write(
        &root,
        "svc.py",
        "class Pg:\n    def query(self):\n        return 1\n\nclass A:\n    def __init__(self):\n        self.db = Pg()\n\nclass B(Base):\n    def run(self):\n        return self.db.query()\n\nclass C(A):\n    def run(self):\n        return self.db.query()\n",
    );
    let index = Index::build(&root).unwrap();
    assert!(calls_from(&index, "svc.py#class:B/method:run").is_empty(), "A's self.db says nothing about B");
    assert_eq!(calls_from(&index, "svc.py#class:C/method:run"), vec!["svc.py#class:Pg/method:query"]);
}

#[test]
fn parameters_and_rebinding_targets_shadow_outer_bindings() {
    let root = fixture("rebinding-shadow");
    write(
        &root,
        "a.py",
        "class Pg:\n    def query(self):\n        return 1\n\nx = Pg()\n\ndef handler(x):\n    return x.query()\n\ndef typed(x: Pg):\n    return x.query()\n\ndef tup(other):\n    x = Pg()\n    x, y = other\n    return x.query()\n\ndef loop(items):\n    x = Pg()\n    for x in items:\n        x.query()\n\ndef ctx(cm):\n    x = Pg()\n    with cm as x:\n        x.query()\n\ndef exc():\n    x = Pg()\n    try:\n        pass\n    except E as x:\n        x.query()\n\ndef walrus():\n    if (w := Pg()):\n        return w.query()\n",
    );
    let index = Index::build(&root).unwrap();
    for f in ["handler", "tup", "loop", "ctx", "exc"] {
        assert!(
            !calls_from(&index, &format!("a.py#fn:{f}")).iter().any(|c| c.ends_with("method:query")),
            "{f}: the rebinding hides the outer x"
        );
    }
    for f in ["typed", "walrus"] {
        assert!(
            calls_from(&index, &format!("a.py#fn:{f}")).contains(&"a.py#class:Pg/method:query".to_string()),
            "{f} should reach Pg.query"
        );
    }
}

#[test]
fn bindings_in_branches_must_agree() {
    let root = fixture("branch-bindings");
    write(
        &root,
        "a.py",
        "class Pg:\n    def query(self):\n        return 1\n\nclass Mongo:\n    def query(self):\n        return 2\n\ndef branchy(flag):\n    if flag:\n        y = Mongo()\n    else:\n        y = Pg()\n    return y.query()\n\ndef override(flag):\n    y = Pg()\n    if flag:\n        y = Mongo()\n    return y.query()\n\ndef agree(flag):\n    if flag:\n        y = Pg()\n    else:\n        y = Pg()\n    return y.query()\n\ndef inside(flag):\n    y = Pg()\n    if flag:\n        y = Mongo()\n        return y.query()\n    return 0\n\ndef sequential():\n    y = Mongo()\n    y = Pg()\n    return y.query()\n",
    );
    let index = Index::build(&root).unwrap();
    let pg = "a.py#class:Pg/method:query".to_string();
    let mongo = "a.py#class:Mongo/method:query".to_string();
    assert!(!calls_from(&index, "a.py#fn:branchy").iter().any(|c| c.ends_with("method:query")));
    assert!(!calls_from(&index, "a.py#fn:override").iter().any(|c| c.ends_with("method:query")));
    assert!(calls_from(&index, "a.py#fn:agree").contains(&pg));
    assert!(calls_from(&index, "a.py#fn:inside").contains(&mongo));
    assert!(calls_from(&index, "a.py#fn:sequential").contains(&pg));
}

#[test]
fn nested_functions_are_visible_only_inside_their_parent() {
    let root = fixture("nested-fn-scope");
    write(
        &root,
        "c.py",
        "def outer():\n    def helper():\n        return 1\n    return helper()\n\ndef other():\n    return helper()\n",
    );
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "c.py#fn:outer"), vec!["c.py#fn:outer/fn:helper"]);
    assert!(calls_from(&index, "c.py#fn:other").is_empty());
}

#[test]
fn methods_are_found_on_the_class_by_id_not_by_name() {
    let root = fixture("class-by-id");
    write(&root, "b.py", "class Config:\n    def load(self):\n        return 1\n");
    write(&root, "a.py", "import ext\n\nclass Config(ext.Base):\n    def other(self):\n        return self.load()\n");
    // Rust: methods in an impl block in another file of the crate still count.
    write(&root, "src/lib.rs", "pub mod model;\npub mod ops;\n");
    write(&root, "src/model.rs", "pub struct Model;\n");
    write(
        &root,
        "src/ops.rs",
        "use crate::model::Model;\nimpl Model {\n    pub fn step(&self) -> u32 { 1 }\n    pub fn run(&self) -> u32 { self.step() }\n}\n",
    );
    let index = Index::build(&root).unwrap();
    assert!(calls_from(&index, "a.py#class:Config/method:other").is_empty(), "b.py's Config is another class");
    assert_eq!(calls_from(&index, "src/ops.rs#impl:Model/method:run"), vec!["src/ops.rs#impl:Model/method:step"]);
}

#[test]
fn imported_class_receivers_resolve_through_the_class() {
    let root = fixture("import-class-recv");
    write(
        &root,
        "lib.py",
        "class Config:\n    @classmethod\n    def load(cls):\n        return cls()\n\ndef load():\n    return None\n\nclass Other:\n    def save(self):\n        return 1\n",
    );
    write(
        &root,
        "main.py",
        "from lib import Config\n\ndef run():\n    return Config.load()\n\ndef missing():\n    return Config.save()\n",
    );
    write(&root, "pkg/__init__.py", "def f():\n    return 0\n");
    write(&root, "pkg/mod.py", "def f():\n    return 1\n");
    write(&root, "use.py", "from pkg import mod\n\ndef go():\n    return mod.f()\n");
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "main.py#fn:run"), vec!["lib.py#class:Config/method:load"]);
    assert!(calls_from(&index, "main.py#fn:missing").is_empty(), "Config has no save; Other.save is not it");
    assert_eq!(calls_from(&index, "use.py#fn:go"), vec!["pkg/mod.py#fn:f"]);
}

#[test]
fn method_lookup_follows_the_python_mro() {
    let root = fixture("python-mro");
    write(
        &root,
        "c.py",
        "class Zed:\n    def m(self):\n        return 'zed'\n\nclass Alpha:\n    def m(self):\n        return 'alpha'\n\nclass C(Zed, Alpha):\n    def run(self):\n        return self.m()\n\nclass Base:\n    def m(self):\n        return 0\n\nclass Left(Base):\n    pass\n\nclass Right(Base):\n    def m(self):\n        return 1\n\nclass D(Left, Right):\n    def m(self):\n        return super().m()\n\n    def run(self):\n        return self.m()\n",
    );
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "c.py#class:C/method:run"), vec!["c.py#class:Zed/method:m"]);
    // Diamond: D → Left → Right → Base, so super().m() is Right.m.
    assert_eq!(calls_from(&index, "c.py#class:D/method:m"), vec!["c.py#class:Right/method:m"]);
    let overrides: Vec<String> = index
        .graph
        .out_edges("c.py#class:D/method:m")
        .iter()
        .filter(|e| e.kind == EdgeKind::Overrides)
        .map(|e| e.to.clone())
        .collect();
    assert_eq!(overrides, vec!["c.py#class:Right/method:m"]);
}

#[test]
fn rust_module_relative_paths_resolve_from_the_importing_module() {
    let root = fixture("rust-relative-use");
    // Two crates, each with a util module: crate:: stays inside its crate.
    write(&root, "crates/a/src/main.rs", "mod util;\nuse crate::util::parse;\nfn main() { parse(); }\n");
    write(&root, "crates/a/src/util.rs", "pub fn parse() {}\n");
    write(&root, "crates/b/src/util.rs", "pub fn parse() {}\n");
    // super:: is the parent module; self:: an inline module, not some other file.
    write(&root, "crates/b/src/net/mod.rs", "pub mod client;\npub fn helper() {}\n");
    write(
        &root,
        "crates/b/src/net/client.rs",
        "use super::helper;\nuse self::inner::shared;\nmod inner { pub fn shared() {} }\nfn go() { helper(); }\nfn other() { shared(); }\n",
    );
    write(&root, "crates/b/src/tools/inner.rs", "pub fn shared() {}\n");
    write(&root, "crates/b/src/net/helpers.rs", "pub fn helper() {}\n");
    let index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "crates/a/src/main.rs#fn:main"), vec!["crates/a/src/util.rs#fn:parse"]);
    assert_eq!(calls_from(&index, "crates/b/src/net/client.rs#fn:go"), vec!["crates/b/src/net/mod.rs#fn:helper"]);
    assert!(
        !calls_from(&index, "crates/b/src/net/client.rs#fn:other").contains(&"crates/b/src/tools/inner.rs#fn:shared".to_string()),
        "self::inner is the inline module, not tools/inner.rs"
    );
}

#[test]
fn incremental_update_follows_field_and_return_type_dependencies() {
    let root = fixture("incr-field-deps");
    write(&root, "repo.py", "class Repo:\n    def save(self):\n        return 1\n\nclass Store:\n    def save(self):\n        return 2\n");
    write(&root, "svc.py", "from repo import Repo, Store\n\nclass Service:\n    def __init__(self):\n        self.repo = Repo()\n");
    write(&root, "factory.py", "from svc import Service\n\ndef make() -> Service:\n    return Service()\n");
    write(&root, "main.py", "from factory import make\n\ndef run():\n    s = make()\n    return s.repo.save()\n");
    let mut index = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "main.py#fn:run"), vec!["factory.py#fn:make", "repo.py#class:Repo/method:save"]);

    write(&root, "svc.py", "from repo import Repo, Store\n\nclass Service:\n    def __init__(self):\n        self.repo = Store()\n");
    index.refresh(&root).unwrap();
    assert_eq!(calls_from(&index, "main.py#fn:run"), vec!["factory.py#fn:make", "repo.py#class:Store/method:save"]);

    // A return type changing in a third file re-resolves the caller too.
    write(&root, "repo.py", "class Repo:\n    def save(self):\n        return 1\n\nclass Store:\n    def save(self):\n        return 2\n\nclass Other:\n    pass\n");
    write(&root, "factory.py", "from svc import Service\nfrom repo import Other\n\ndef make() -> Other:\n    return Other()\n");
    index.refresh(&root).unwrap();
    let fresh = Index::build(&root).unwrap();
    assert_eq!(calls_from(&index, "main.py#fn:run"), calls_from(&fresh, "main.py#fn:run"));
    assert_eq!(calls_from(&index, "main.py#fn:run"), vec!["factory.py#fn:make"]);
}
