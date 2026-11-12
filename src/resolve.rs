//! Reference resolution — the stage that decides "what is connected to what,"
//! in three passes over one shared symbol table:
//!
//!   1. `resolve_heritage`  — class → base class (EXTENDS / IMPLEMENTS edges),
//!      import-aware, since the base is often defined in another file.
//!   2. `compute_overrides` — method → the base-chain method it shadows
//!      (OVERRIDES edges). This is what makes dynamic dispatch visible.
//!   3. `resolve_calls`     — call site → target (CALLS edges), using, in
//!      strength order: receiver typing (self/this, constructor bindings, AND
//!      type annotations on params/locals/fields), import module paths mapped
//!      onto repo files **through re-export chains** (barrel `index.ts`,
//!      `__init__.py`, `pub use`), then honest name-tier fallbacks.
//!
//! Properties the tools online don't give you:
//!
//!   * **Refusal.** A name imported from outside the repo produces NO edge.
//!   * **Determinism.** Sorted candidates, total tie-breaks: the same repo
//!     always produces the byte-identical graph.
//!   * **Annotation-powered receivers without an LSP.** `def f(u: User)` /
//!     `constructor(private repo: UserRepo)` / `let x: Foo` all type the
//!     receiver straight from the AST.
//!
//! Confidence ladder (documented contract):
//!   0.95  self/this method found on own type · unique global candidate
//!   0.90  self/this via base chain · import path lands on exactly 1 file
//!   0.85  typed-receiver hit · single same-file candidate · re-export hop
//!   0.75  import path lands on several files (best proximity) · method cap
//!   0.70  import missed but a local definition shadows it
//!   0.60  several same-file candidates (document order)
//!   0.40  ambiguous cross-file guess, ranked by directory proximity
//!   none  external import → refuse
//!
//! The LSP seam: a language server's answers enter at 1.0 later; everything
//! below becomes fallback. Nothing downstream changes.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::extract::{Binding, Heritage, Import, RawRef, Reexport};
use crate::graph::Graph;
use crate::identity;
use crate::lang;
use crate::types::{Edge, EdgeKind, Node, SymbolId, SymbolKind};

/// class/type id → resolved base ids (sorted, deterministic).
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
        // Determinism: sort once here; every downstream tie-break inherits it.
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
    /// Every file we know about — including pure barrel files that define no
    /// symbols and therefore never appear in `by_file`.
    files: Vec<String>,
}

impl<'a, 'g> Ctx<'a, 'g> {
    fn new(table: &'a SymbolTable<'g>, facts: &'a Facts<'a>) -> Self {
        let mut files: HashSet<String> = HashSet::new();
        files.extend(table.by_file.keys().map(|s| s.to_string()));
        files.extend(facts.imports.keys().cloned());
        files.extend(facts.reexports.keys().cloned());
        let mut files: Vec<String> = files.into_iter().collect();
        files.sort();
        Ctx { table, facts, files }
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

    /// Files that plausibly implement a module path. Go and Java modules name
    /// *packages* (directories), so matching runs against the file's directory
    /// there; everywhere else the module names a file.
    fn files_matching(&self, module_path: &str, lang: &str) -> Vec<&str> {
        let dir_mode = matches!(lang, "go" | "java");
        self.files
            .iter()
            .map(String::as_str)
            .filter(|f| {
                if dir_mode {
                    let dir = f.rsplit_once('/').map_or("", |(d, _)| d);
                    dir == module_path || dir.ends_with(&format!("/{module_path}"))
                } else {
                    file_matches_module(f, module_path)
                }
            })
            .collect()
    }

    fn lang_of_file(&self, file: &str) -> &'static str {
        if let Some(n) = self.table.file_nodes(file).first() {
            return n.lang;
        }
        lang::detect(Path::new(file)).map(|l| l.name).unwrap_or("unknown")
    }

    /// Resolve `target` through a module path, chasing re-export chains:
    /// TS/JS barrels (`export { x } from`, `export * from`) and Python/Rust
    /// forwarding imports (`from .mod import x` in `__init__.py`, `pub use`).
    fn via_module(
        &self,
        module_path: &str,
        target: &str,
        from_file: &str,
        lang: &str,
        depth: u32,
        visited: &mut HashSet<String>,
    ) -> Option<(SymbolId, f32)> {
        let files = self.files_matching(module_path, lang);
        if files.is_empty() {
            return None;
        }

        // Direct: the symbol is defined in a matched file. Prefer top-level
        // definitions — an import cannot bind a method buried inside a class.
        let direct: Vec<&Node> = self
            .table
            .candidates(target)
            .iter()
            .copied()
            .filter(|n| files.contains(&n.file.as_str()) && n.kind.is_callable())
            .collect();
        let top: Vec<&Node> = direct
            .iter()
            .copied()
            .filter(|n| identity::parent_of(&n.id).is_none())
            .collect();
        let pool = if top.is_empty() { &direct } else { &top };
        match pool.len() {
            1 => return Some((pool[0].id.clone(), 0.90)),
            0 => {}
            _ => {
                let best = best_by_proximity(pool, from_file);
                return Some((best.id.clone(), 0.75));
            }
        }

        if depth == 0 {
            return None;
        }

        // Hops: the matched file forwards the name from somewhere else.
        for f in files {
            if !visited.insert(format!("{f}|{target}")) {
                continue;
            }
            let flang = self.lang_of_file(f);

            // JS/TS barrels: named first (precise), then blanket.
            let mut hops: Vec<(&str, &str)> = Vec::new(); // (module, next_target)
            for re in self.reexports_of(f) {
                match &re.name {
                    Some(n) if n == target => hops.push((&re.module, target)),
                    None => hops.push((&re.module, target)),
                    _ => {}
                }
            }
            // Python/Rust: a top-level import IS a re-export.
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
                    if let Some((id, conf)) =
                        self.via_module(&path, next_target, from_file, flang, depth - 1, visited)
                    {
                        return Some((id, conf.min(0.85)));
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

/// Resolve every heritage fact into EXTENDS/IMPLEMENTS edges and the base map
/// the later passes walk. Bases resolve import-aware, through barrels too.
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
            let Some((base_id, confidence)) =
                pick(&ctx, &base_candidates, target, file, subject.lang, import)
            else {
                continue; // base is external (framework class) — refuse
            };
            if base_id == subject.id {
                continue;
            }
            edges.push(Edge {
                from: subject.id.clone(),
                to: base_id.clone(),
                kind: if h.implements { EdgeKind::Implements } else { EdgeKind::Extends },
                confidence,
            });
            bases.entry(subject.id.clone()).or_default().push(base_id);
        }
    }

    for v in bases.values_mut() {
        v.sort();
        v.dedup();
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
        let Some(subject) = table.graph.node(class_id) else { continue };
        // Methods of the type: any Method in this file whose parent container
        // shares the type's name (covers class bodies and split impl blocks).
        for node in table.file_nodes(&subject.file) {
            if !matches!(node.kind, SymbolKind::Method) {
                continue;
            }
            let Some(parent) = identity::parent_of(&node.id).and_then(|p| table.graph.node(p))
            else {
                continue;
            };
            if parent.name != subject.name || !parent.kind.is_container() {
                continue;
            }
            if let Some((shadowed, conf)) =
                find_method_in_chain(table, bases, class_id, &node.name, 1)
            {
                edges.push(Edge {
                    from: node.id.clone(),
                    to: shadowed,
                    kind: EdgeKind::Overrides,
                    confidence: conf,
                });
            }
        }
    }
    edges
}

/// Find a method on a type by NAME rather than id composition: any Method
/// whose parent container shares the type's name, preferring the type's own
/// file. Name-based lookup unifies `struct:Foo` with every `impl:Foo` block
/// and survives `$n`-disambiguated ids.
fn method_on_type(table: &SymbolTable, type_id: &str, method: &str) -> Option<SymbolId> {
    let type_node = table.graph.node(type_id)?;
    let mut hits: Vec<(&Node, bool)> = Vec::new();
    for cand in table.candidates(method) {
        if !matches!(cand.kind, SymbolKind::Method) {
            continue;
        }
        let Some(parent) = identity::parent_of(&cand.id).and_then(|p| table.graph.node(p))
        else {
            continue;
        };
        if parent.kind.is_container() && parent.name == type_node.name {
            hits.push((cand, parent.file == type_node.file));
        }
    }
    // Same-file parents first, then id order (candidates are pre-sorted).
    hits.sort_by_key(|(n, same_file)| (!*same_file, n.id.clone()));
    hits.first().map(|(n, _)| n.id.clone())
}

/// Walk the base chain looking for the method. `start_depth` 1 skips the type
/// itself (override lookup); 0 includes it (receiver-call lookup).
fn find_method_in_chain(
    table: &SymbolTable,
    bases: &ClassBases,
    class_id: &str,
    method: &str,
    start_depth: u32,
) -> Option<(SymbolId, f32)> {
    let mut frontier: Vec<String> = vec![class_id.to_string()];
    for depth in 0..8u32 {
        let mut next = Vec::new();
        for cid in &frontier {
            if depth >= start_depth {
                if let Some(id) = method_on_type(table, cid, method) {
                    let conf = if depth == 0 { 0.95 } else { 0.90 };
                    return Some((id, conf));
                }
            }
            if let Some(bs) = bases.get(cid.as_str()) {
                next.extend(bs.iter().cloned());
            }
        }
        if next.is_empty() {
            return None;
        }
        frontier = next;
    }
    None
}

// ---------------------------------------------------------------------------
// Pass 3: calls
// ---------------------------------------------------------------------------

/// Resolve call sites into CALLS edges. Only the given `refs` are resolved —
/// everything on a full build, just the dirty subset on an incremental update.
pub fn resolve_calls(
    table: &SymbolTable,
    refs: &[RawRef],
    facts: &Facts,
    bases: &ClassBases,
) -> Vec<Edge> {
    let ctx = Ctx::new(table, facts);
    let mut edges = Vec::new();
    for r in refs {
        if let Some((from, to, confidence)) = resolve_ref_inner(&ctx, r, bases) {
            edges.push(Edge { from, to, kind: EdgeKind::Calls, confidence });
        }
    }
    edges
}

/// HTML pages → the CSS rules they actually use, by `class`/`id` name. Not a
/// call — several rules legitimately apply to one page at once (that's the
/// whole point of a cascade), so every matching `Rule` is linked, each at
/// full confidence (an exact selector-name match is not a guess the way an
/// ambiguous function name is).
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
                edges.push(Edge {
                    from: page.id.clone(),
                    to: rule.id.clone(),
                    kind: EdgeKind::Imports,
                    confidence: 1.0,
                });
            }
        }
    }
    edges
}

/// Resolve a single call site → `(enclosing symbol, target, confidence)`.
/// Exposed so the write layer (rename) can ask per-site questions.
pub fn resolve_ref(
    table: &SymbolTable,
    r: &RawRef,
    facts: &Facts,
    bases: &ClassBases,
) -> Option<(SymbolId, SymbolId, f32)> {
    let ctx = Ctx::new(table, facts);
    resolve_ref_inner(&ctx, r, bases)
}

fn resolve_ref_inner(
    ctx: &Ctx,
    r: &RawRef,
    bases: &ClassBases,
) -> Option<(SymbolId, SymbolId, f32)> {
    let file_nodes = ctx.table.file_nodes(&r.file);
    // A call at file top level has no owning symbol (yet).
    let from = enclosing(file_nodes, r.site_byte)?;

    let resolved = if r.method {
        resolve_method_call(ctx, r, from, bases)
    } else {
        let (cands, import) = ctx.lookup(&r.file, &r.name);
        let target = import.map(|i| i.target.as_str()).unwrap_or(&r.name);
        pick(ctx, &cands, target, &r.file, r.lang, import)
    };
    resolved.map(|(to, confidence)| (from.id.clone(), to, confidence))
}

/// Method-call resolution, strongest signal first:
///   self/this/cls → own type, then base chain (0.95 / 0.90)
///   typed receiver (annotation, param, field, constructor) → that type's
///     chain (≤0.85, scaled by how sure the type resolution was)
///   fallback → name tiers, capped at 0.75 (receiver truly unknown)
fn resolve_method_call(
    ctx: &Ctx,
    r: &RawRef,
    from: &Node,
    bases: &ClassBases,
) -> Option<(SymbolId, f32)> {
    if let Some(recv) = &r.receiver {
        if matches!(recv.as_str(), "self" | "this" | "cls") {
            if let Some(class_id) = enclosing_class(ctx.table, from) {
                if let Some(hit) =
                    find_method_in_chain(ctx.table, bases, &class_id, &r.name, 0)
                {
                    return Some(hit);
                }
            }
        } else if let Some(imp) = ctx
            .imports_of(&r.file)
            .iter()
            .find(|i| i.name == *recv && i.module.is_some())
        {
            // The receiver is an imported package/module: `util.Helper()` in
            // Go, `b.func()` after Python's `import a.b`. Resolve the member
            // inside the module's files (re-export chasing included).
            if let Module::Internal(path) =
                normalize_module(imp.module.as_deref().unwrap_or(""), &r.file, r.lang)
            {
                let mut visited = HashSet::new();
                if let Some((id, conf)) =
                    ctx.via_module(&path, &r.name, &r.file, r.lang, REEXPORT_HOPS, &mut visited)
                {
                    return Some((id, conf.min(0.85)));
                }
            }
            return None; // external package — no fake edges
        } else if let Some(b) = latest_binding(ctx.bindings_of(&r.file), recv, r.site_byte) {
            // The receiver has a known type name (annotation or constructor).
            // Resolve that type import-aware, then walk its method chain.
            let (cands, import) = ctx.lookup(&r.file, &b.ctor);
            let type_candidates: Vec<&Node> = {
                let all: Vec<&Node> =
                    cands.iter().copied().filter(|n| n.kind.is_container()).collect();
                let types: Vec<&Node> =
                    all.iter().copied().filter(|n| n.kind != SymbolKind::Impl).collect();
                if types.is_empty() { all } else { types }
            };
            let target = import.map(|i| i.target.as_str()).unwrap_or(&b.ctor);
            if let Some((class_id, ctor_conf)) =
                pick(ctx, &type_candidates, target, &r.file, r.lang, import)
            {
                if let Some((target_id, _)) =
                    find_method_in_chain(ctx.table, bases, &class_id, &r.name, 0)
                {
                    return Some((target_id, 0.85f32.min(ctor_conf)));
                }
            }
        }
    }
    // Receiver unknown: name matching may still guess, but must stay humble.
    let (cands, _) = ctx.lookup(&r.file, &r.name);
    pick(ctx, &cands, &r.name, &r.file, r.lang, None)
        .map(|(id, conf)| (id, conf.min(0.75)))
}

/// The type enclosing a symbol, walking out through nested functions.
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

/// The nearest type binding of `var` before the call site in this file.
fn latest_binding<'a>(bindings: &'a [Binding], var: &str, site: usize) -> Option<&'a Binding> {
    bindings
        .iter()
        .filter(|b| b.var == var && b.site_byte < site)
        .max_by_key(|b| b.site_byte)
}

/// The deepest symbol whose span contains this byte offset.
fn enclosing<'a>(nodes: &[&'a Node], byte: usize) -> Option<&'a Node> {
    nodes
        .iter()
        .copied()
        .filter(|n| n.span.contains_byte(byte))
        .max_by_key(|n| n.span.start_byte)
}

// ---------------------------------------------------------------------------
// Shared name-tier picker
// ---------------------------------------------------------------------------

/// Are these two languages allowed to call into each other? Exact match
/// always is; otherwise only the JS-family group, which genuinely interop in
/// real repos (a `.js` file importing a `.ts` module and vice versa, JSX
/// event handlers calling into plain JS). Everything else — C, Python, Rust,
/// Go, Java, CSS — only ever resolves against its own language.
fn same_lang_family(a: &str, b: &str) -> bool {
    const JS_FAMILY: &[&str] = &["javascript", "typescript", "tsx", "html"];
    a == b || (JS_FAMILY.contains(&a) && JS_FAMILY.contains(&b))
}

/// Choose the best target from `candidates` for `target_name` used in
/// `from_file`. See the confidence ladder at the top of this module.
fn pick(
    ctx: &Ctx,
    candidates: &[&Node],
    target_name: &str,
    from_file: &str,
    lang: &str,
    import: Option<&Import>,
) -> Option<(SymbolId, f32)> {
    // Never let a name collision cross a language boundary: a CSS rule or a
    // C union sharing a name with some unrelated function is not a call
    // target, and a C function must never resolve to a same-named Python
    // function just because both exist somewhere in the repo. JS/TS/TSX/HTML
    // are one family because they routinely call into each other for real.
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

    // --- Tier 1: the file explicitly imported this name. ---
    if let Some(imp) = import {
        if let Some(module) = &imp.module {
            match normalize_module(module, from_file, lang) {
                Module::Internal(path) => {
                    let mut visited = HashSet::new();
                    if let Some(hit) = ctx.via_module(
                        &path,
                        target_name,
                        from_file,
                        lang,
                        REEXPORT_HOPS,
                        &mut visited,
                    ) {
                        return Some(hit);
                    }
                    // Imported, but the path leads nowhere in the repo.
                    if let Some(l) = local.first() {
                        return Some((l.id.clone(), 0.70)); // local shadow
                    }
                    return None; // external — no fake edges
                }
                Module::External => {
                    if let Some(l) = local.first() {
                        return Some((l.id.clone(), 0.70));
                    }
                    return None;
                }
            }
        }
        if candidates.len() == 1 {
            return Some((candidates[0].id.clone(), 0.85));
        }
    }

    if candidates.is_empty() {
        return None;
    }

    // --- Tier 2: unambiguous or locally-defined names. ---
    if candidates.len() == 1 {
        return Some((candidates[0].id.clone(), 0.95));
    }
    if local.len() == 1 {
        return Some((local[0].id.clone(), 0.85));
    }
    if !local.is_empty() {
        return Some((local[0].id.clone(), 0.60));
    }

    // --- Tier 3: ambiguous cross-file guess, ranked by directory proximity. ---
    let best = best_by_proximity(candidates, from_file);
    Some((best.id.clone(), 0.40))
}

/// Deterministic "closest cousin": most shared leading directory components,
/// ties broken by smallest id.
fn best_by_proximity<'a>(nodes: &[&'a Node], from_file: &str) -> &'a Node {
    nodes
        .iter()
        .copied()
        .min_by(|a, b| {
            dir_proximity(&b.file, from_file)
                .cmp(&dir_proximity(&a.file, from_file))
                .then_with(|| a.id.cmp(&b.id))
        })
        .expect("best_by_proximity called with empty slice")
}

/// Shared leading directory components between two file paths.
fn dir_proximity(a: &str, b: &str) -> usize {
    let dir_a = a.rsplit_once('/').map_or("", |(d, _)| d);
    let dir_b = b.rsplit_once('/').map_or("", |(d, _)| d);
    dir_a
        .split('/')
        .zip(dir_b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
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
                    Module::Internal(parts.join("/"))
                }
            } else {
                Module::Internal(module.replace('.', "/"))
            }
        }
        "rust" => {
            let segs: Vec<&str> = module
                .split("::")
                .filter(|s| !matches!(*s, "crate" | "self" | "super"))
                .collect();
            if segs.is_empty() {
                Module::External
            } else {
                Module::Internal(segs.join("/"))
            }
        }
        "go" => {
            // Import paths are rooted at the module URL (`github.com/u/p/util`)
            // which the repo layout doesn't contain — the package DIRECTORY is
            // the last segment. Directory-mode matching does the rest.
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

/// Does a candidate's file plausibly implement a module path?
fn file_matches_module(file: &str, module_path: &str) -> bool {
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    let stem = stem
        .strip_suffix("/__init__")
        .or_else(|| stem.strip_suffix("/index"))
        .or_else(|| stem.strip_suffix("/mod"))
        .unwrap_or(stem);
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
            Module::Internal(p) if p == "pkg/sibling"
        ));
        assert!(matches!(
            normalize_module("..other", "pkg/sub/c.py", "python"),
            Module::Internal(p) if p == "pkg/other"
        ));
        assert!(matches!(
            normalize_module(".", "pkg/b.py", "python"),
            Module::Internal(p) if p == "pkg"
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
