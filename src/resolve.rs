//! Reference resolution over one shared symbol table, in three passes:
//!   1. `resolve_heritage`: EXTENDS / IMPLEMENTS edges from a type to its bases.
//!   2. `compute_overrides`: OVERRIDES edges from a method to the same-named
//!      method in the base chain.
//!   3. `resolve_calls`: CALLS edges from a call site's enclosing node to the
//!      target. `resolve_imports` and `resolve_style_refs` add IMPORTS edges.
//!
//! A bare name is resolved by `pick`, which tries in order:
//!   1. imported from a repo module: the single definition the module path
//!      reaches, following re-export chains up to `REEXPORT_HOPS` hops
//!   2. imported, but the module is external or reaches nothing: the single
//!      same-file definition (resolution stops here for imported names)
//!   3. imported with no module path: the single candidate repo-wide
//!   4. the single same-file definition
//!   5. the single definition visible across files without an import
//!      (C, plain JS/HTML, the same Go/Java package directory)
//! Method calls resolve through the receiver's type (`resolve_method_call`).
//! Candidates are limited to the caller's language family. Ambiguity produces
//! no edge: if no rule yields exactly one candidate, the reference stays
//! unresolved. Candidates are sorted by id, so output is deterministic.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use crate::extract::{Binding, Heritage, Import, RawRef, Reexport};
use crate::graph::Graph;
use crate::identity;
use crate::lang;
use crate::types::{Edge, EdgeKind, Node, SymbolId, SymbolKind};

/// class/type id → resolved base ids, in declaration order.
pub type ClassBases = HashMap<SymbolId, Vec<SymbolId>>;

/// Per-file facts the resolver consumes, borrowed from the index.
pub struct Facts<'a> {
    pub imports: &'a HashMap<String, Vec<Import>>,
    pub bindings: &'a HashMap<String, Vec<Binding>>,
    pub reexports: &'a HashMap<String, Vec<Reexport>>,
    pub heritage: &'a HashMap<String, Vec<Heritage>>,
}

/// How many re-export hops to chase before giving up (cycle-safe via visited).
const REEXPORT_HOPS: u32 = 3;

// ---------------------------------------------------------------------------
// Symbol table
// ---------------------------------------------------------------------------

/// Sorted lookup structures over the graph's nodes, shared by all passes.
pub struct SymbolTable<'g> {
    graph: &'g Graph,
    by_name: HashMap<&'g str, Vec<&'g Node>>,
    by_file: HashMap<&'g str, Vec<&'g Node>>,
}

impl<'g> SymbolTable<'g> {
    pub fn new(graph: &'g Graph) -> Self {
        let mut by_name: HashMap<&str, Vec<&Node>> = HashMap::new();
        let mut by_file: HashMap<&str, Vec<&Node>> = HashMap::new();
        for node in graph.nodes() {
            by_name.entry(node.name.as_str()).or_default().push(node);
            by_file.entry(node.file.as_str()).or_default().push(node);
        }
        // Sorted by id so every downstream tie-break is deterministic.
        for v in by_name.values_mut() {
            v.sort_by(|a, b| a.id.cmp(&b.id));
        }
        for v in by_file.values_mut() {
            v.sort_by(|a, b| a.id.cmp(&b.id));
        }
        SymbolTable { graph, by_name, by_file }
    }

    fn candidates(&self, name: &str) -> &[&'g Node] {
        self.by_name.get(name).map(Vec::as_slice).unwrap_or(&[])
    }

    fn file_nodes(&self, file: &str) -> &[&'g Node] {
        self.by_file.get(file).map(Vec::as_slice).unwrap_or(&[])
    }
}

// ---------------------------------------------------------------------------
// Resolution context: table + facts + the file universe
// ---------------------------------------------------------------------------

struct Ctx<'a, 'g> {
    table: &'a SymbolTable<'g>,
    facts: &'a Facts<'a>,
    /// Every parsed file, plus files that only contribute import or re-export
    /// facts (barrel files may define no symbols).
    files: Vec<String>,
    /// Language of `files[i]`.
    file_lang: Vec<&'static str>,
    /// Module-path suffix → indexes into `files` whose stem ends with it
    /// (`app/routes/api` is filed under itself, `routes/api` and `api`), and
    /// the same for directories (Go/Java packages).
    by_stem_suffix: HashMap<String, Vec<usize>>,
    by_dir_suffix: HashMap<String, Vec<usize>>,
    /// Directories absolute Python module paths are anchored at (see
    /// `python_source_roots`); `""` is the repo root.
    py_roots: HashSet<String>,
    /// Memo of top-level `via_module` answers: (module, target, lang).
    via_memo: std::cell::RefCell<HashMap<(String, String, String), Option<SymbolId>>>,
}

/// Every `/`-suffix of a path, including the path itself: `a/b/c` →
/// `a/b/c`, `b/c`, `c`.
fn path_suffixes(path: &str) -> impl Iterator<Item = &str> {
    std::iter::once(path).chain(path.match_indices('/').map(move |(i, _)| &path[i + 1..]))
}

impl<'a, 'g> Ctx<'a, 'g> {
    fn new(table: &'a SymbolTable<'g>, facts: &'a Facts<'a>) -> Self {
        let mut files: HashSet<String> = HashSet::new();
        // Only files with a grammar can implement a module, so `config.yaml`
        // never satisfies `import config`.
        files.extend(
            table
                .by_file
                .iter()
                .filter(|(_, nodes)| {
                    nodes.first().map_or(false, |n| lang::by_name(n.lang).is_some())
                })
                .map(|(f, _)| f.to_string()),
        );
        files.extend(facts.imports.keys().cloned());
        files.extend(facts.reexports.keys().cloned());
        let mut files: Vec<String> = files.into_iter().collect();
        files.sort();
        let file_lang: Vec<&'static str> = files
            .iter()
            .map(|f| {
                table
                    .file_nodes(f)
                    .first()
                    .map(|n| n.lang)
                    .or_else(|| lang::detect(Path::new(f)).map(|l| l.name))
                    .unwrap_or("unknown")
            })
            .collect();
        let mut by_stem_suffix: HashMap<String, Vec<usize>> = HashMap::new();
        let mut by_dir_suffix: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            for suf in path_suffixes(module_stem(f)) {
                by_stem_suffix.entry(suf.to_string()).or_default().push(i);
            }
            let dir = f.rsplit_once('/').map_or("", |(d, _)| d);
            for suf in path_suffixes(dir) {
                by_dir_suffix.entry(suf.to_string()).or_default().push(i);
            }
        }
        let py_roots: HashSet<String> = python_source_roots(
            files.iter().zip(&file_lang).filter(|(_, l)| **l == "python").map(|(f, _)| f.as_str()),
        )
        .into_iter()
        .collect();
        Ctx {
            table,
            facts,
            files,
            file_lang,
            by_stem_suffix,
            by_dir_suffix,
            py_roots,
            via_memo: Default::default(),
        }
    }

    /// `via_module` with the full hop budget and a fresh cycle guard,
    /// memoized per (module, target, lang).
    fn via_module_top(&self, module_path: &str, target: &str, lang: &str) -> Option<SymbolId> {
        let key = (module_path.to_string(), target.to_string(), lang.to_string());
        if let Some(hit) = self.via_memo.borrow().get(&key) {
            return hit.clone();
        }
        let mut visited = HashSet::new();
        let out = self.via_module(module_path, target, lang, REEXPORT_HOPS, &mut visited);
        self.via_memo.borrow_mut().insert(key, out.clone());
        out
    }

    fn imports_of(&self, file: &str) -> &'a [Import] {
        self.facts.imports.get(file).map(Vec::as_slice).unwrap_or(&[])
    }

    fn reexports_of(&self, file: &str) -> &'a [Reexport] {
        self.facts.reexports.get(file).map(Vec::as_slice).unwrap_or(&[])
    }

    fn bindings_of(&self, file: &str) -> &'a [Binding] {
        self.facts.bindings.get(file).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Import-aware candidate lookup: `local_name` as written at the call site
    /// is mapped through any `import x as y` to the original symbol name.
    fn lookup(&self, file: &str, local_name: &str) -> (Vec<&'g Node>, Option<&'a Import>) {
        let import = self.imports_of(file).iter().find(|i| i.name == local_name);
        let target = import.map(|i| i.target.as_str()).unwrap_or(local_name);
        (self.table.candidates(target).to_vec(), import)
    }

    /// Files that may implement a module path. Go and Java modules name
    /// packages, so they match the file's directory; other languages match the
    /// file's module stem. A path starting with `/` is anchored at the repo
    /// root and matches only that exact stem. An absolute Python path matches
    /// a stem only at the repo root or under a Python source root.
    fn files_matching(&self, module_path: &str, lang: &str) -> Vec<&str> {
        let out = self.files_matching_exact(module_path, lang);
        // A Rust path anchored at a crate root names `lib.rs` / `main.rs`.
        if out.is_empty() && lang == "rust" && module_path.starts_with('/') {
            for root_file in ["lib", "main"] {
                let hit = self.files_matching_exact(&format!("{module_path}/{root_file}"), lang);
                if !hit.is_empty() {
                    return hit;
                }
            }
        }
        out
    }

    fn files_matching_exact(&self, module_path: &str, lang: &str) -> Vec<&str> {
        let dir_mode = matches!(lang, "go" | "java");
        let index = if dir_mode { &self.by_dir_suffix } else { &self.by_stem_suffix };
        let anchored = module_path.strip_prefix('/');
        let key = anchored.unwrap_or(module_path);
        index
            .get(key)
            .into_iter()
            .flatten()
            // Only files in the importer's language family match:
            // `import "./util"` in TS never matches `util.py`.
            .filter(|&&i| same_lang_family(self.file_lang[i], lang))
            .filter(|&&i| {
                if dir_mode {
                    return true;
                }
                let stem = module_stem(&self.files[i]);
                if anchored.is_some() {
                    return stem == key;
                }
                if lang != "python" {
                    return true;
                }
                match stem.strip_suffix(key) {
                    Some("") => true,
                    Some(prefix) => prefix
                        .strip_suffix('/')
                        .map_or(false, |root| self.py_roots.contains(root)),
                    None => false,
                }
            })
            .map(|&i| self.files[i].as_str())
            .collect()
    }

    fn lang_of_file(&self, file: &str) -> &'static str {
        if let Some(n) = self.table.file_nodes(file).first() {
            return n.lang;
        }
        lang::detect(Path::new(file)).map(|l| l.name).unwrap_or("unknown")
    }

    /// Resolves `target` through a module path to a single definition, following
    /// re-exports for up to `depth` hops: TS/JS `export { x } from` and
    /// `export * from`, and top-level imports in Python/Rust files.
    fn via_module(
        &self,
        module_path: &str,
        target: &str,
        lang: &str,
        depth: u32,
        visited: &mut HashSet<String>,
    ) -> Option<SymbolId> {
        let files = self.files_matching(module_path, lang);
        if files.is_empty() {
            return None;
        }

        // Definitions in a matched file, preferring top-level ones. An import
        // never binds a method or a function nested in another function.
        let direct: Vec<&Node> = self
            .table
            .candidates(target)
            .iter()
            .copied()
            .filter(|n| files.contains(&n.file.as_str()) && n.kind.is_callable())
            .filter(|n| n.kind != SymbolKind::Method && !nested_in_function(self.table, n))
            .collect();
        let top: Vec<&Node> = direct
            .iter()
            .copied()
            .filter(|n| identity::parent_of(&n.id).is_none())
            .collect();
        let pool = if top.is_empty() { &direct } else { &top };
        // A Rust `impl Foo` block is not a second definition of `Foo`: when
        // the type itself is there, the import names the type.
        let real: Vec<&Node> = pool.iter().copied().filter(|n| n.kind != SymbolKind::Impl).collect();
        let pool = if real.is_empty() { pool } else { &real };
        match pool.len() {
            1 => return Some(pool[0].id.clone()),
            0 => {}
            // Several matching definitions: ambiguous, no result.
            _ => return None,
        }

        if depth == 0 {
            return None;
        }

        // Follow re-exports from the matched files.
        for f in files {
            if !visited.insert(format!("{f}|{target}")) {
                continue;
            }
            let flang = self.lang_of_file(f);

            // Re-export facts (JS/TS), named or blanket, in file order.
            let mut hops: Vec<(&str, &str)> = Vec::new(); // (module, next_target)
            for re in self.reexports_of(f) {
                match &re.name {
                    Some(n) if n == target => hops.push((&re.module, target)),
                    None => hops.push((&re.module, target)),
                    _ => {}
                }
            }
            // Python/Rust: a top-level import also acts as a re-export.
            if matches!(flang, "python" | "rust") {
                for i in self.imports_of(f) {
                    if i.name == target {
                        if let Some(m) = &i.module {
                            hops.push((m, &i.target));
                        }
                    }
                }
            }

            for (module, next_target) in hops {
                if let Module::Internal(path) = normalize_module(module, f, flang) {
                    if let Some(id) =
                        self.via_module(&path, next_target, flang, depth - 1, visited)
                    {
                        return Some(id);
                    }
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Pass 1: heritage
// ---------------------------------------------------------------------------

/// Resolves heritage facts into EXTENDS/IMPLEMENTS edges and returns them with
/// the type → bases map used by the later passes. Bases resolve through `pick`.
pub fn resolve_heritage(table: &SymbolTable, facts: &Facts) -> (Vec<Edge>, ClassBases) {
    let ctx = Ctx::new(table, facts);
    let mut edges = Vec::new();
    let mut bases: ClassBases = HashMap::new();

    let mut files: Vec<&String> = facts.heritage.keys().collect();
    files.sort();

    for file in files {
        for h in &facts.heritage[file.as_str()] {
            // Subject: a container with that name in this file. Prefer the
            // real type node over its impl blocks.
            let mut subjects: Vec<&Node> = table
                .file_nodes(file)
                .iter()
                .copied()
                .filter(|n| n.kind.is_container() && n.name == h.subject)
                .collect();
            subjects.sort_by_key(|n| (n.kind == SymbolKind::Impl, n.id.clone()));
            let Some(subject) = subjects.first() else { continue };

            let (cands, import) = ctx.lookup(file, &h.base);
            let base_candidates: Vec<&Node> = {
                let all: Vec<&Node> =
                    cands.iter().copied().filter(|n| n.kind.is_container()).collect();
                let types: Vec<&Node> =
                    all.iter().copied().filter(|n| n.kind != SymbolKind::Impl).collect();
                if types.is_empty() { all } else { types }
            };
            let target = import.map(|i| i.target.as_str()).unwrap_or(&h.base);
            let Some(base_id) = pick(&ctx, &base_candidates, target, file, subject.lang, import)
            else {
                continue; // base is external or ambiguous
            };
            if base_id == subject.id {
                continue;
            }
            edges.push(Edge {
                from: subject.id.clone(),
                to: base_id.clone(),
                kind: if h.implements { EdgeKind::Implements } else { EdgeKind::Extends },
            });
            let list = bases.entry(subject.id.clone()).or_default();
            if !list.contains(&base_id) {
                list.push(base_id);
            }
        }
    }
    (edges, bases)
}

// ---------------------------------------------------------------------------
// Pass 2: overrides
// ---------------------------------------------------------------------------

/// For every type with a known base chain, link each of its methods to the
/// same-named method it shadows up the chain.
pub fn compute_overrides(table: &SymbolTable, bases: &ClassBases) -> Vec<Edge> {
    let mut edges = Vec::new();
    let mut class_ids: Vec<&SymbolId> = bases.keys().collect();
    class_ids.sort();

    for class_id in class_ids {
        // Methods of the type: those whose parent is the type itself or one
        // of its impl blocks.
        let family = type_family(table, class_id);
        let mut files: Vec<&str> =
            family.iter().filter_map(|id| identity::file_of(id)).collect();
        files.sort();
        files.dedup();
        for file in files {
            for node in table.file_nodes(file) {
                if node.kind != SymbolKind::Method {
                    continue;
                }
                let Some(parent) = identity::parent_of(&node.id) else { continue };
                if !family.iter().any(|f| f == parent) {
                    continue;
                }
                if let Some(shadowed) = find_method_in_chain(table, bases, class_id, &node.name, 1) {
                    edges.push(Edge { from: node.id.clone(), to: shadowed, kind: EdgeKind::Overrides });
                }
            }
        }
    }
    edges
}

/// The crate source root a Rust file belongs to: the path up to its nearest
/// enclosing `src` directory, or the repo root when there is none.
fn rust_crate_root(file: &str) -> &str {
    let dir = file.rsplit_once('/').map_or("", |(d, _)| d);
    let mut end = None;
    let mut pos = 0;
    for seg in dir.split('/') {
        pos += seg.len();
        if seg == "src" {
            end = Some(pos);
        }
        pos += 1;
    }
    end.map_or("", |e| &dir[..e])
}

/// The type an impl block belongs to: a non-impl container of the same name
/// in the same file, else the only one in the same Rust crate. Any other id
/// is returned unchanged.
fn canonical_type(table: &SymbolTable, id: &str) -> SymbolId {
    let Some(n) = table.graph.node(id) else { return id.to_string() };
    if n.kind != SymbolKind::Impl {
        return id.to_string();
    }
    let is_type = |c: &Node| c.kind.is_container() && c.kind != SymbolKind::Impl && c.name == n.name;
    if let Some(t) = table.file_nodes(&n.file).iter().find(|c| is_type(c)) {
        return t.id.clone();
    }
    if n.lang == "rust" {
        let root = rust_crate_root(&n.file);
        let same_crate: Vec<&&Node> = table
            .candidates(&n.name)
            .iter()
            .filter(|c| is_type(c))
            .filter(|c| c.lang == "rust" && rust_crate_root(&c.file) == root)
            .collect();
        if let [one] = same_crate.as_slice() {
            return one.id.clone();
        }
    }
    id.to_string()
}

/// A type together with its impl blocks: the canonical type node, the impl
/// blocks of the same name in its file, and (Rust) impl blocks elsewhere in
/// the crate whose canonical type it is.
fn type_family(table: &SymbolTable, id: &str) -> Vec<SymbolId> {
    let canon = canonical_type(table, id);
    let mut out = vec![canon.clone()];
    if let Some(t) = table.graph.node(&canon) {
        for c in table.candidates(&t.name) {
            if c.kind != SymbolKind::Impl || out.contains(&c.id) {
                continue;
            }
            let same = if c.file == t.file {
                true
            } else {
                t.lang == "rust"
                    && c.lang == "rust"
                    && rust_crate_root(&c.file) == rust_crate_root(&t.file)
                    && canonical_type(table, &c.id) == canon
            };
            if same {
                out.push(c.id.clone());
            }
        }
    }
    if !out.iter().any(|x| x == id) {
        out.push(id.to_string());
    }
    out
}

/// Finds a method on a type by name: a Method whose parent is the type or one
/// of its impl blocks (`type_family`), preferring the type's own file.
fn method_on_type(table: &SymbolTable, type_id: &str, method: &str) -> Option<SymbolId> {
    let family = type_family(table, type_id);
    let home = identity::file_of(&family[0]).unwrap_or("");
    let mut hits: Vec<&Node> = table
        .candidates(method)
        .iter()
        .copied()
        .filter(|c| c.kind == SymbolKind::Method)
        .filter(|c| identity::parent_of(&c.id).map_or(false, |p| family.iter().any(|f| f == p)))
        .collect();
    hits.sort_by_key(|n| (n.file != home, n.id.clone()));
    hits.first().map(|n| n.id.clone())
}

/// The method resolution order of a type: the type, then its bases in C3
/// linearization order (Python's MRO). When the bases admit no consistent
/// linearization, a left-to-right depth-first order with duplicates dropped.
fn mro(table: &SymbolTable, bases: &ClassBases, class_id: &str) -> Vec<SymbolId> {
    let start = canonical_type(table, class_id);
    let mut stack = Vec::new();
    linearize(bases, &start, &mut stack).unwrap_or_else(|| {
        let mut out = Vec::new();
        dfs_order(bases, &start, 0, &mut out);
        out
    })
}

fn linearize(bases: &ClassBases, c: &str, stack: &mut Vec<String>) -> Option<Vec<SymbolId>> {
    if stack.len() > 16 || stack.iter().any(|s| s == c) {
        return None; // cycle or runaway depth
    }
    let bs = match bases.get(c) {
        Some(bs) if !bs.is_empty() => bs.clone(),
        _ => return Some(vec![c.to_string()]),
    };
    stack.push(c.to_string());
    let mut seqs: Vec<Vec<SymbolId>> = Vec::new();
    for b in &bs {
        seqs.push(linearize(bases, b, stack)?);
    }
    stack.pop();
    seqs.push(bs);
    let mut out = vec![c.to_string()];
    loop {
        seqs.retain(|s| !s.is_empty());
        if seqs.is_empty() {
            return Some(out);
        }
        let head = seqs
            .iter()
            .map(|s| s[0].clone())
            .find(|h| !seqs.iter().any(|s| s[1..].contains(h)))?;
        for s in seqs.iter_mut() {
            if s[0] == head {
                s.remove(0);
            }
        }
        out.push(head);
    }
}

fn dfs_order(bases: &ClassBases, c: &str, depth: u32, out: &mut Vec<SymbolId>) {
    if depth > 16 || out.iter().any(|x| x == c) {
        return;
    }
    out.push(c.to_string());
    for b in bases.get(c).into_iter().flatten() {
        dfs_order(bases, b, depth + 1, out);
    }
}

/// Searches the type's MRO for the method. `start_depth` 1 skips the type
/// itself (override and `super()` lookup); 0 includes it (receiver calls).
fn find_method_in_chain(
    table: &SymbolTable,
    bases: &ClassBases,
    class_id: &str,
    method: &str,
    start_depth: u32,
) -> Option<SymbolId> {
    mro(table, bases, class_id)
        .iter()
        .skip(start_depth as usize)
        .find_map(|cid| method_on_type(table, cid, method))
}

/// Whether the node is defined inside a function or method body.
fn nested_in_function(table: &SymbolTable, n: &Node) -> bool {
    identity::parent_of(&n.id)
        .and_then(|p| table.graph.node(p))
        .map_or(false, |p| matches!(p.kind, SymbolKind::Function | SymbolKind::Method))
}

/// Whether a candidate is visible at `byte` in `file`: a definition nested in
/// a function is visible only inside that function.
fn visible_at(table: &SymbolTable, n: &Node, file: &str, byte: usize) -> bool {
    match identity::parent_of(&n.id).and_then(|p| table.graph.node(p)) {
        Some(p) if matches!(p.kind, SymbolKind::Function | SymbolKind::Method) => {
            p.file == file && p.span.contains_byte(byte)
        }
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Pass 3: calls
// ---------------------------------------------------------------------------

/// Resolves the given call sites into CALLS edges.
pub fn resolve_calls(
    table: &SymbolTable,
    refs: &[RawRef],
    facts: &Facts,
    bases: &ClassBases,
) -> Vec<Edge> {
    let ctx = Ctx::new(table, facts);
    let mut edges = Vec::new();
    for r in refs {
        if let Some((from, to)) = resolve_ref_inner(&ctx, r, bases) {
            edges.push(Edge { from, to, kind: EdgeKind::Calls });
        }
    }
    edges
}

/// Links each HTML page node to every CSS `Rule` named by one of its
/// `class`/`id` tokens (IMPORTS edges). All matching rules are linked, since
/// several rules can apply to the same element.
pub fn resolve_style_refs(
    table: &SymbolTable,
    file_style_refs: &HashMap<String, Vec<String>>,
    files: impl IntoIterator<Item = String>,
) -> Vec<Edge> {
    let mut edges = Vec::new();
    let mut pages: Vec<String> = files.into_iter().collect();
    pages.sort();
    for file in pages {
        let Some(style_refs) = file_style_refs.get(&file) else { continue };
        let Some(page) = table.file_nodes(&file).iter().find(|n| n.kind == SymbolKind::Module)
        else {
            continue;
        };
        for name in style_refs {
            let mut rules: Vec<&Node> = table
                .candidates(name)
                .iter()
                .copied()
                .filter(|n| n.kind == SymbolKind::Rule)
                .collect();
            rules.sort_by(|a, b| a.id.cmp(&b.id));
            for rule in rules {
                edges.push(Edge { from: page.id.clone(), to: rule.id.clone(), kind: EdgeKind::Imports });
            }
        }
    }
    edges
}

/// IMPORTS edges from the node containing each import statement (normally the
/// file's heading) to its target, which is, in order: the imported symbol
/// (through re-export chains); else the single repo file the module path names;
/// for Go/Java, the single package directory instead. External or ambiguous
/// imports produce no edge.
pub fn resolve_imports(
    table: &SymbolTable,
    facts: &Facts,
    files: impl IntoIterator<Item = String>,
) -> Vec<Edge> {
    let ctx = Ctx::new(table, facts);
    let mut edges = Vec::new();
    let mut files: Vec<String> = files.into_iter().collect();
    files.sort();
    files.dedup();
    for file in files {
        let Some(imports) = facts.imports.get(&file) else { continue };
        let lang = ctx.lang_of_file(&file);
        let file_nodes = table.file_nodes(&file);
        let mut seen: HashSet<(SymbolId, SymbolId)> = HashSet::new();
        for imp in imports {
            let Some(module) = imp.module.as_deref() else { continue };
            let Some(owner) = enclosing(file_nodes, imp.site_byte) else { continue };
            let Module::Internal(path) = normalize_module(module, &file, lang) else { continue };

            let target = ctx
                .via_module_top(&path, &imp.target, lang)
                .or_else(|| {
                    let matched = ctx.files_matching(&path, lang);
                    if matches!(lang, "go" | "java") {
                        let mut dirs: Vec<String> = matched
                            .iter()
                            .map(|f| format!("{}/", f.rsplit_once('/').map_or("", |(d, _)| d)))
                            .collect();
                        dirs.sort();
                        dirs.dedup();
                        match dirs.as_slice() {
                            [d] if table.graph.node(d).is_some() => Some(d.clone()),
                            _ => None,
                        }
                    } else {
                        match matched.as_slice() {
                            [f] if table.graph.node(f).is_some() => Some(f.to_string()),
                            _ => None,
                        }
                    }
                });
            let Some(to) = target else { continue };
            if to == owner.id || to == file {
                continue;
            }
            if seen.insert((owner.id.clone(), to.clone())) {
                edges.push(Edge { from: owner.id.clone(), to, kind: EdgeKind::Imports });
            }
        }
    }
    edges
}

/// The repo symbol an import statement brings in, if its module path resolves
/// to exactly one definition.
pub fn import_target(table: &SymbolTable, facts: &Facts, file: &str, imp: &Import) -> Option<SymbolId> {
    let ctx = Ctx::new(table, facts);
    let lang = ctx.lang_of_file(file);
    let Module::Internal(path) = normalize_module(imp.module.as_deref()?, file, lang) else { return None };
    ctx.via_module_top(&path, &imp.target, lang)
}

/// Could `module` (as written in `importing_file`) name `candidate_file`?
/// An over-approximation used to find importers whose edges may change when
/// `candidate_file` changes.
pub fn module_may_match(module: &str, importing_file: &str, lang: &str, candidate_file: &str) -> bool {
    let Module::Internal(path) = normalize_module(module, importing_file, lang) else {
        return false;
    };
    let path = path.trim_start_matches('/');
    if matches!(lang, "go" | "java") {
        let dir = candidate_file.rsplit_once('/').map_or("", |(d, _)| d);
        dir == path || dir.ends_with(&format!("/{path}"))
    } else {
        file_matches_module(candidate_file, &path)
    }
}

/// Resolves many call sites with one shared context, so the module index and
/// memo are built once. Returns `(enclosing symbol, target)` per site.
pub fn resolve_refs(
    table: &SymbolTable,
    refs: &[&RawRef],
    facts: &Facts,
    bases: &ClassBases,
) -> Vec<Option<(SymbolId, SymbolId)>> {
    let ctx = Ctx::new(table, facts);
    refs.iter().map(|r| resolve_ref_inner(&ctx, r, bases)).collect()
}

/// Resolves a single call site to `(enclosing symbol, target)`.
pub fn resolve_ref(
    table: &SymbolTable,
    r: &RawRef,
    facts: &Facts,
    bases: &ClassBases,
) -> Option<(SymbolId, SymbolId)> {
    let ctx = Ctx::new(table, facts);
    resolve_ref_inner(&ctx, r, bases)
}

fn resolve_ref_inner(ctx: &Ctx, r: &RawRef, bases: &ClassBases) -> Option<(SymbolId, SymbolId)> {
    let file_nodes = ctx.table.file_nodes(&r.file);
    // A call in top-level code is owned by its heading/loose region.
    let from = enclosing(file_nodes, r.site_byte)?;

    let to = if r.method {
        resolve_method_call(ctx, r, from, bases)
    } else {
        let (cands, import) = ctx.lookup(&r.file, &r.name);
        // A bare call never names a method, nor a function nested in another
        // function it is not inside.
        let cands: Vec<&Node> = cands
            .into_iter()
            .filter(|n| n.kind != SymbolKind::Method && visible_at(ctx.table, n, &r.file, r.site_byte))
            .collect();
        let target = import.map(|i| i.target.as_str()).unwrap_or(&r.name);
        pick(ctx, &cands, target, &r.file, r.lang, import)
    };
    to.map(|to| (from.id.clone(), to))
}

/// Resolves a method call by its receiver, first match wins:
///   1. `self`/`this`/`cls`/`Self`: the enclosing type and its MRO
///   2. an imported name: a class (its MRO) when the import names a class,
///      else the member of the imported module, file or package
///   3. a type name (`Util.helper()`): that type and its MRO
///   4. a receiver with a known type: that type and its MRO
/// A receiver of unknown type produces no edge.
fn resolve_method_call(ctx: &Ctx, r: &RawRef, from: &Node, bases: &ClassBases) -> Option<SymbolId> {
    if let Some(recv) = &r.receiver {
        if matches!(recv.as_str(), "self" | "this" | "cls" | "Self") {
            if let Some(class_id) = enclosing_class(ctx.table, from) {
                if let Some(hit) = find_method_in_chain(ctx.table, bases, &class_id, &r.name, 0) {
                    return Some(hit);
                }
            }
        } else if recv == "super" {
            // `super().m()` / `super.m()`: the MRO, skipping the enclosing class.
            let class_id = enclosing_class(ctx.table, from)?;
            return find_method_in_chain(ctx.table, bases, &class_id, &r.name, 1);
        } else if let Some(imp) = ctx
            .imports_of(&r.file)
            .iter()
            .find(|i| i.name == *recv && i.module.is_some())
        {
            let Module::Internal(path) =
                normalize_module(imp.module.as_deref().unwrap_or(""), &r.file, r.lang)
            else {
                return None; // external package
            };
            if imp.whole_module {
                // `import a.b` then `b.f()`; a Go package: the module member.
                return ctx.via_module_top(&path, &r.name, r.lang);
            }
            // `from lib import Config` then `Config.load()`: the imported
            // symbol. A class resolves through its MRO; anything else has no
            // known members.
            if let Some(sym) = ctx.via_module_top(&path, &imp.target, r.lang) {
                let node = ctx.table.graph.node(&sym)?;
                if node.kind.is_container() {
                    return find_method_in_chain(ctx.table, bases, &sym, &r.name, 0);
                }
                return None;
            }
            // `from pkg import mod` then `mod.f()`: the imported name is a
            // submodule file of the package.
            let sub = format!("{path}/{}", imp.target);
            if !ctx.files_matching(&sub, r.lang).is_empty() {
                return ctx.via_module_top(&sub, &r.name, r.lang);
            }
            return None;
        } else if let Some(class_id) = type_named(ctx, &r.file, recv, r.lang) {
            // Static/class call such as `Util.helper()`.
            return find_method_in_chain(ctx.table, bases, &class_id, &r.name, 0);
        } else if let Some(class_id) = receiver_type(ctx, &r.file, recv, r.site_byte, from, bases) {
            // Typed receiver: an annotation or constructor in scope, a declared
            // return type, an ORM lookup, or typed fields (`self.index.graph`).
            return find_method_in_chain(ctx.table, bases, &class_id, &r.name, 0);
        }
    }
    // Receiver of unknown type (`f.read()`, `a().b()`): no edge.
    None
}

/// Resolve `name`, used as a type in `file`, to one container node.
fn type_named(ctx: &Ctx, file: &str, name: &str, lang: &str) -> Option<SymbolId> {
    if name.contains('.') || matches!(name, "self" | "this" | "cls" | "super" | "Self") {
        return None;
    }
    let (cands, import) = ctx.lookup(file, name);
    let types: Vec<&Node> = {
        let all: Vec<&Node> = cands.iter().copied().filter(|n| n.kind.is_container()).collect();
        let real: Vec<&Node> = all.iter().copied().filter(|n| n.kind != SymbolKind::Impl).collect();
        if real.is_empty() { all } else { real }
    };
    if types.is_empty() {
        return None;
    }
    let target = import.map(|i| i.target.as_str()).unwrap_or(name);
    pick(ctx, &types, target, file, lang, import)
}

/// Whether an un-imported name in `from_file` (of language `lang`) can refer to
/// a definition in `cand_file`: always for C, JavaScript and HTML; for Go and
/// Java only within the same directory; never for other languages.
fn cross_file_visible(lang: &str, from_file: &str, cand_file: &str) -> bool {
    let dir = |f: &str| f.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    match lang {
        "c" | "javascript" | "html" => true,
        "go" | "java" => dir(from_file) == dir(cand_file),
        _ => false,
    }
}

/// The type enclosing a symbol, walking out through nested functions (up to 8
/// levels).
fn enclosing_class(table: &SymbolTable, from: &Node) -> Option<SymbolId> {
    let mut cur = identity::parent_of(&from.id)?.to_string();
    for _ in 0..8 {
        match table.graph.node(&cur) {
            Some(n) if n.kind.is_container() => return Some(cur),
            Some(_) => cur = identity::parent_of(&cur)?.to_string(),
            None => return None,
        }
    }
    None
}

/// The type whose body holds byte `site` of `file`: the innermost container
/// at that point, or the one enclosing the innermost symbol there.
fn class_at(table: &SymbolTable, file: &str, site: usize) -> Option<SymbolId> {
    let n = enclosing(table.file_nodes(file), site)?;
    if n.kind.is_container() {
        Some(n.id.clone())
    } else {
        enclosing_class(table, n)
    }
}

fn is_field_path(var: &str) -> bool {
    var.starts_with("self.") || var.starts_with("this.")
}

/// The type `var` holds at `site`: `None` when no binding of `var` is in
/// scope, `Some(None)` when bindings exist but give no single type.
///
/// Bindings in scope are those of the same function (or an enclosing one) or
/// module level; for `self.x` / `this.x`, those made inside the enclosing
/// class or its impl blocks. Among the bindings before the call, the latest
/// one decides when its block contains the call. Otherwise (it sits in a
/// branch the call is not inside) every binding from the latest enclosing
/// one onward must give the same type; for fields, every typed binding in
/// the class must. An annotation/constructor beats a value-derived type at
/// the same site.
fn binding_at(
    ctx: &Ctx,
    file: &str,
    var: &str,
    site: usize,
    from: &Node,
    own_class: Option<&str>,
    bases: &ClassBases,
) -> Option<Option<SymbolId>> {
    let file_nodes = ctx.table.file_nodes(file);
    let field = is_field_path(var);
    let family: Vec<SymbolId> = match (field, own_class) {
        (true, Some(c)) => type_family(ctx.table, c),
        (true, None) => return None,
        _ => Vec::new(),
    };
    let in_scope = |b: &Binding| -> bool {
        if field {
            return class_at(ctx.table, file, b.site_byte).map_or(false, |c| family.contains(&c));
        }
        match enclosing(file_nodes, b.site_byte) {
            None => true,
            Some(o) if o.kind.is_region() => true, // module level: whole file
            // a top-level constant/variable node (`client = Client()`) is module level too
            Some(o) if o.kind == SymbolKind::Constant && identity::parent_of(&o.id).is_none() => true,
            Some(o) => o.span.start_byte <= from.span.start_byte && from.span.end_byte <= o.span.end_byte,
        }
    };
    let mut pool: Vec<&Binding> = ctx
        .bindings_of(file)
        .iter()
        .filter(|b| b.var == var && (field || b.site_byte < site) && in_scope(b))
        .collect();
    // One binding per site, the explicit one first.
    pool.sort_by_key(|b| (b.site_byte, b.ctor.starts_with('~')));
    pool.dedup_by_key(|b| b.site_byte);
    let covers = |b: &Binding| b.block_start <= site && site < b.block_end;
    let before: Vec<&Binding> = pool.iter().copied().filter(|b| b.site_byte < site).collect();
    if pool.is_empty() {
        return None;
    }
    let type_of = |b: &Binding| binding_type(ctx, file, b, own_class, bases);
    if let Some(last) = before.last() {
        if covers(last) {
            return Some(type_of(last));
        }
    }
    let rest: Vec<&Binding> = match before.iter().rposition(|b| covers(b)) {
        Some(i) => before[i..].to_vec(),
        None if field => pool.clone(),
        None => before.clone(),
    };
    let mut types: Vec<Option<SymbolId>> = rest.iter().map(|b| type_of(b)).collect();
    if field {
        types.retain(Option::is_some);
    }
    types.sort();
    types.dedup();
    Some(match types.as_slice() {
        [one] => one.clone(),
        _ => None,
    })
}

/// The type a binding gives its name, as a container id. Explicit
/// annotations/constructors name the type; value-derived ones (`~…`) may
/// name a class, a function (its declared return type), `Type.method` or
/// `self.method` (that method's return type).
fn binding_type(ctx: &Ctx, file: &str, b: &Binding, self_class: Option<&str>, bases: &ClassBases) -> Option<SymbolId> {
    let src = b.ctor.trim_start_matches('~');
    if src.is_empty() {
        return None;
    }
    let lang = ctx.lang_of_file(file);
    if let Some((recv, method)) = src.split_once('.') {
        let class_id = if matches!(recv, "self" | "this" | "cls" | "Self") {
            self_class?.to_string()
        } else {
            type_named(ctx, file, recv, lang)?
        };
        let m = find_method_in_chain(ctx.table, bases, &class_id, method, 0)?;
        return return_type(ctx, &m, Some(&class_id));
    }
    if let Some(t) = type_named(ctx, file, src, lang) {
        return Some(t);
    }
    // A function call: the type is whatever it declares it returns.
    let (cands, import) = ctx.lookup(file, src);
    let funcs: Vec<&Node> = cands
        .iter()
        .copied()
        .filter(|n| n.kind == SymbolKind::Function && visible_at(ctx.table, n, file, b.site_byte))
        .collect();
    let target = import.map(|i| i.target.as_str()).unwrap_or(src);
    let f = pick(ctx, &funcs, target, file, lang, import)?;
    return_type(ctx, &f, None)
}

/// The declared return type of function `fn_id`, resolved in its own file.
/// `Self` is the containing type (`owner`, or the method's parent).
fn return_type(ctx: &Ctx, fn_id: &str, owner: Option<&str>) -> Option<SymbolId> {
    let f = ctx.table.graph.node(fn_id)?;
    match f.ret_type.as_str() {
        "" => None,
        "Self" | "self" => owner
            .map(str::to_string)
            .or_else(|| identity::parent_of(fn_id).map(str::to_string))
            .filter(|p| ctx.table.graph.node(p).map_or(false, |n| n.kind.is_container())),
        t => type_named(ctx, &f.file, t, f.lang),
    }
}

/// The type of a receiver expression: a variable or `self`, followed by any
/// number of field hops (`self.index.graph`), each typed by that class's own
/// field annotations or `self.x = Foo()` assignments.
fn receiver_type(ctx: &Ctx, file: &str, recv: &str, site: usize, from: &Node, bases: &ClassBases) -> Option<SymbolId> {
    let own_class = enclosing_class(ctx.table, from);
    let segs: Vec<&str> = recv.split('.').collect();
    // Longest prefix with a binding in this file wins (`self.repo` is
    // usually bound directly); otherwise start from `self` / a variable.
    let mut start: Option<(usize, SymbolId)> = None;
    for k in (1..=segs.len()).rev() {
        let prefix = segs[..k].join(".");
        if let Some(t) = binding_at(ctx, file, &prefix, site, from, own_class.as_deref(), bases) {
            start = t.map(|t| (k, t));
            break; // the nearest binding decides, even when it is untypable
        }
        if k == 1 && matches!(segs[0], "self" | "this" | "cls") {
            start = own_class.clone().map(|c| (1, c));
        }
    }
    let (mut k, mut ty) = start?;
    while k < segs.len() {
        ty = field_type(ctx, &ty, segs[k], bases)?;
        k += 1;
    }
    Some(ty)
}

/// The declared type of field `field` on class `class_id`: the `self.f` /
/// `this.f` bindings made inside the first type in its MRO that binds the
/// field (the type itself or its impl blocks). Returns `None` when those
/// bindings disagree.
fn field_type(ctx: &Ctx, class_id: &str, field: &str, bases: &ClassBases) -> Option<SymbolId> {
    let vars = [format!("self.{field}"), format!("this.{field}")];
    for cls in mro(ctx.table, bases, class_id) {
        let family = type_family(ctx.table, &cls);
        let mut files: Vec<&str> = family.iter().filter_map(|id| identity::file_of(id)).collect();
        files.sort();
        files.dedup();
        let mut seen = false;
        let mut found: Vec<SymbolId> = Vec::new();
        for f in files {
            for b in ctx.bindings_of(f) {
                if !vars.contains(&b.var) {
                    continue;
                }
                if !class_at(ctx.table, f, b.site_byte).map_or(false, |c| family.contains(&c)) {
                    continue;
                }
                seen = true;
                if let Some(t) = binding_type(ctx, f, b, Some(&cls), bases) {
                    found.push(t);
                }
            }
        }
        if seen {
            found.sort();
            found.dedup();
            return match found.as_slice() {
                [one] => Some(one.clone()),
                _ => None,
            };
        }
    }
    None
}

/// The innermost node whose span contains this byte offset: a symbol, or —
/// for code outside every symbol — the heading or loose region holding it.
/// File/dir skeleton nodes never own code.
fn enclosing<'a>(nodes: &[&'a Node], byte: usize) -> Option<&'a Node> {
    nodes
        .iter()
        .copied()
        .filter(|n| !n.kind.is_skeleton() && n.span.contains_byte(byte))
        .max_by_key(|n| (n.span.start_byte, std::cmp::Reverse(n.span.end_byte)))
}

// ---------------------------------------------------------------------------
// Shared name-tier picker
// ---------------------------------------------------------------------------

/// Whether references may resolve between the two languages: identical
/// languages, or both in the JS family (JavaScript, TypeScript, TSX, HTML).
fn same_lang_family(a: &str, b: &str) -> bool {
    const JS_FAMILY: &[&str] = &["javascript", "typescript", "tsx", "html"];
    a == b || (JS_FAMILY.contains(&a) && JS_FAMILY.contains(&b))
}

/// Chooses the target for `target_name` used in `from_file`, or `None` when no
/// rule yields exactly one candidate. Rules are listed in the module header.
fn pick(
    ctx: &Ctx,
    candidates: &[&Node],
    target_name: &str,
    from_file: &str,
    lang: &str,
    import: Option<&Import>,
) -> Option<SymbolId> {
    // Only callable kinds in the caller's language family are candidates.
    let candidates: Vec<&Node> = candidates
        .iter()
        .copied()
        .filter(|n| n.kind.is_callable() && same_lang_family(n.lang, lang))
        .collect();
    let candidates = candidates.as_slice();

    let local: Vec<&Node> = candidates
        .iter()
        .copied()
        .filter(|n| n.file == from_file)
        .collect();

    // --- The file explicitly imported this name. ---
    if let Some(imp) = import {
        if let Some(module) = &imp.module {
            match normalize_module(module, from_file, lang) {
                Module::Internal(path) => {
                    if let Some(id) =
                        ctx.via_module_top(&path, target_name, lang)
                    {
                        return Some(id);
                    }
                    // The path reaches nothing in the repo: only a single
                    // same-file definition shadowing the import qualifies.
                    return match local.len() {
                        1 => Some(local[0].id.clone()),
                        _ => None, // no single shadowing definition
                    };
                }
                Module::External => {
                    return match local.len() {
                        1 => Some(local[0].id.clone()),
                        _ => None,
                    };
                }
            }
        }
        // Imported without a module path: a single candidate qualifies;
        // otherwise fall through to the rules below.
        if candidates.len() == 1 {
            return Some(candidates[0].id.clone());
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // --- Not imported: a same-file definition, or a name the language
    //     makes visible across files (see `cross_file_visible`). ---
    if local.len() == 1 {
        return Some(local[0].id.clone());
    }
    if !local.is_empty() {
        return None; // several same-file definitions: ambiguous
    }
    let visible: Vec<&Node> = candidates
        .iter()
        .copied()
        .filter(|n| cross_file_visible(lang, from_file, &n.file))
        .collect();
    if visible.len() == 1 {
        return Some(visible[0].id.clone());
    }

    // Zero or several cross-file candidates: no edge.
    None
}

/// A module path, classified: does it plausibly live in this repo?
enum Module {
    Internal(String),
    External,
}

/// Normalize a raw module string into a matchable path, per language.
fn normalize_module(module: &str, importing_file: &str, lang: &str) -> Module {
    match lang {
        "python" => {
            if module.starts_with('.') {
                // Relative import: one dot = this package, each extra dot = up
                // one. `.mod` in pkg/b.py → pkg/mod.
                let dots = module.chars().take_while(|c| *c == '.').count();
                let rest = &module[dots..];
                let dir = importing_file.rsplit_once('/').map_or("", |(d, _)| d);
                let mut parts: Vec<&str> = if dir.is_empty() {
                    Vec::new()
                } else {
                    dir.split('/').collect()
                };
                for _ in 1..dots {
                    if parts.pop().is_none() {
                        return Module::External; // escaped the repo
                    }
                }
                if !rest.is_empty() {
                    parts.extend(rest.split('.'));
                }
                if parts.is_empty() {
                    Module::External
                } else {
                    Module::Internal(format!("/{}", parts.join("/")))
                }
            } else {
                Module::Internal(module.replace('.', "/"))
            }
        }
        "rust" => {
            // `crate::`, `self::` and `super::` paths are anchored at the
            // crate's src root or the importing module's directory; other
            // paths match by suffix.
            let segs: Vec<&str> = module.split("::").filter(|s| !s.is_empty()).collect();
            let mut base: Option<String> = None;
            let mut i = 0;
            match segs.first().copied() {
                Some("crate") => {
                    base = Some(rust_crate_root(importing_file).to_string());
                    i = 1;
                }
                Some("self") | Some("super") => {
                    let mut dir = rust_module_dir(importing_file);
                    if segs[0] == "self" {
                        i = 1;
                    }
                    while segs.get(i) == Some(&"super") {
                        match dir.rsplit_once('/') {
                            Some((parent, _)) => dir = parent.to_string(),
                            None if !dir.is_empty() => dir = String::new(),
                            None => return Module::External, // escaped the repo
                        }
                        i += 1;
                    }
                    base = Some(dir);
                }
                _ => {}
            }
            let rest = segs[i..].join("/");
            match base {
                Some(b) => {
                    let joined = [b.as_str(), rest.as_str()]
                        .iter()
                        .filter(|p| !p.is_empty())
                        .copied()
                        .collect::<Vec<_>>()
                        .join("/");
                    if joined.is_empty() {
                        Module::External
                    } else {
                        Module::Internal(format!("/{joined}"))
                    }
                }
                None if rest.is_empty() => Module::External,
                None => Module::Internal(rest),
            }
        }
        "go" => {
            // Import paths start with the module URL (`github.com/u/p/util`),
            // which is not part of the repo layout; only the last segment (the
            // package directory) is kept and matched against directories.
            let last = module.rsplit('/').next().unwrap_or(module);
            if last.is_empty() {
                Module::External
            } else {
                Module::Internal(last.to_string())
            }
        }
        "java" => Module::Internal(module.replace('.', "/")),
        // javascript / typescript
        _ => {
            if module.starts_with("./") || module.starts_with("../") || module == "." {
                Module::Internal(resolve_relative(module, importing_file))
            } else if module.contains('/') {
                Module::Internal(module.trim_start_matches('@').to_string())
            } else {
                Module::External // bare package name: `react`, `lodash`
            }
        }
    }
}

/// The directory holding a Rust file's child modules: `src/a/b.rs` →
/// `src/a/b`; `mod.rs`, `lib.rs` and `main.rs` → their own directory.
fn rust_module_dir(file: &str) -> String {
    let stem = file.strip_suffix(".rs").unwrap_or(file);
    let (dir, name) = stem.rsplit_once('/').unwrap_or(("", stem));
    if matches!(name, "mod" | "lib" | "main") {
        dir.to_string()
    } else {
        stem.to_string()
    }
}

/// Directories that hold top-level Python packages or modules, given the
/// repo's Python files: the repo root (`""`); the parent of every package
/// (a directory with `__init__.py`) whose parent is not itself a package;
/// and non-package directories named `src`, `lib` or `Lib` that hold
/// Python files.
pub fn python_source_roots<'f>(files: impl Iterator<Item = &'f str>) -> BTreeSet<String> {
    let files: Vec<&str> = files.collect();
    let dir_of = |f: &str| f.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let packages: HashSet<String> = files
        .iter()
        .filter(|f| {
            let name = f.rsplit('/').next().unwrap_or(f);
            matches!(name, "__init__.py" | "__init__.pyi")
        })
        .map(|f| dir_of(f))
        .filter(|d| !d.is_empty())
        .collect();
    let mut roots: BTreeSet<String> = BTreeSet::new();
    roots.insert(String::new());
    for pkg in &packages {
        let parent = dir_of(pkg);
        if !packages.contains(&parent) {
            roots.insert(parent);
        }
    }
    for f in &files {
        let dir = dir_of(f);
        let name = dir.rsplit('/').next().unwrap_or(&dir);
        if matches!(name, "src" | "lib" | "Lib") && !packages.contains(&dir) {
            roots.insert(dir);
        }
    }
    roots
}

/// Join a `./`-style relative module onto the importing file's directory.
fn resolve_relative(module: &str, importing_file: &str) -> String {
    let dir = importing_file.rsplit_once('/').map_or("", |(d, _)| d);
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in module.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// The module path a file implements: extension dropped, and a package
/// entry file (`__init__`, `index`, `mod`) standing for its directory.
fn module_stem(file: &str) -> &str {
    let (stem, ext) = file.rsplit_once('.').unwrap_or((file, ""));
    // Only each language's own "this directory's module" file collapses
    // into its directory: a Rust or Python module literally named `index`
    // is just `index`, not its parent directory.
    let package_file = match ext {
        "py" | "pyi" => "/__init__",
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => "/index",
        "rs" => "/mod",
        _ => return stem,
    };
    stem.strip_suffix(package_file).unwrap_or(stem)
}

/// Does a candidate's file plausibly implement a module path?
fn file_matches_module(file: &str, module_path: &str) -> bool {
    let stem = module_stem(file);
    stem == module_path || stem.ends_with(&format!("/{module_path}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_matching_handles_index_files() {
        assert!(file_matches_module("src/utils/helpers.py", "utils/helpers"));
        assert!(file_matches_module("utils/__init__.py", "utils"));
        assert!(file_matches_module("src/lib/index.ts", "src/lib"));
        assert!(file_matches_module("src/graph.rs", "graph"));
        // `index` only collapses for JS/TS; a Rust/Python `index` module is itself.
        assert!(file_matches_module("src/index.rs", "index"));
        assert!(file_matches_module("app/index.py", "app/index"));
        assert!(!file_matches_module("src/index.rs", "src"));
        assert!(!file_matches_module("src/other.py", "utils"));
    }

    #[test]
    fn relative_modules_resolve_against_importer() {
        assert_eq!(resolve_relative("./util", "src/app/main.ts"), "src/app/util");
        assert_eq!(resolve_relative("../lib/x", "src/app/main.ts"), "src/lib/x");
        assert_eq!(resolve_relative("./a", "top.ts"), "a");
    }

    #[test]
    fn python_relative_imports_normalize() {
        assert!(matches!(
            normalize_module(".sibling", "pkg/b.py", "python"),
            Module::Internal(p) if p == "/pkg/sibling"
        ));
        assert!(matches!(
            normalize_module("..other", "pkg/sub/c.py", "python"),
            Module::Internal(p) if p == "/pkg/other"
        ));
        assert!(matches!(
            normalize_module(".", "pkg/b.py", "python"),
            Module::Internal(p) if p == "/pkg"
        ));
    }

    #[test]
    fn bare_js_packages_are_external() {
        assert!(matches!(
            normalize_module("react", "src/app.tsx", "typescript"),
            Module::External
        ));
        assert!(matches!(
            normalize_module("./local", "src/app.tsx", "typescript"),
            Module::Internal(_)
        ));
    }
}
