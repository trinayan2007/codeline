//! Turn a parsed file into code-bearing symbol nodes + structural edges + raw
//! call references.
//!
//! The clever bit is deriving *scope* without hand-writing per-language AST
//! recursion. We run one tags query to collect every definition and every call
//! site, then reconstruct nesting purely from **span containment**: sort
//! definitions so parents come first, then walk them with a stack, and each
//! definition's parent is whatever open definition still encloses it. That gives
//! us the scope chain that `identity.rs` turns into a stable id — and it works
//! identically for Python, TS, Rust, or anything you add later.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node as TsNode, Query, QueryCursor, QueryMatch, QueryPredicateArg};

use crate::hashing;
use crate::identity::{self, Segment};
use crate::lang::Lang;
use crate::parse;
use crate::types::{Node, Span, SymbolId, SymbolKind};

/// An unresolved call site. Resolution to a target symbol happens later
/// (`resolve.rs`), once every file's symbols are known.
#[derive(Debug, Clone)]
pub struct RawRef {
    pub name: String,
    pub site_byte: usize,
    pub file: String,
    /// Language of the *calling* file — resolution needs it to interpret that
    /// file's import module paths.
    pub lang: &'static str,
    /// True for `obj.name()`-style calls. The receiver is unknown, so import
    /// facts (which bind bare names, not property accesses) must not apply —
    /// resolution needs receiver-type inference instead (see `resolve.rs`).
    pub method: bool,
    /// For method calls where the receiver is a simple name: `self`, `this`,
    /// `cls`, or a local variable. Lets resolution do receiver-type inference.
    pub receiver: Option<String>,
}

/// A heritage fact: `subject` (a class/struct defined in this file) extends or
/// implements `base` (which may live anywhere, including behind an import).
#[derive(Debug, Clone)]
pub struct Heritage {
    pub subject: String,
    pub base: String,
    pub implements: bool,
}

/// A constructor binding: `var = Ctor(...)` / `new Ctor()` / `Ctor::new()`.
/// Whether `ctor` really names a class is decided at resolve time.
#[derive(Debug, Clone)]
pub struct Binding {
    pub var: String,
    pub ctor: String,
    pub site_byte: usize,
}

/// An import fact: this file binds `name`, optionally from a known module path.
/// The strongest resolution signal we have short of an LSP.
#[derive(Debug, Clone)]
pub struct Import {
    /// The local binding — what call sites in this file actually say.
    pub name: String,
    /// The original symbol name at the source (differs from `name` for
    /// `import x as y` / `use a::b as c`; equals `name` otherwise).
    pub target: String,
    /// Raw module text as written (`auth.service`, `./utils`, `crate::graph`,
    /// `.rel`). `None` when the query couldn't see one.
    pub module: Option<String>,
}

/// A re-export fact: this file forwards `name` (or, when `name` is `None`,
/// potentially anything) from `module`. Barrel files (`index.ts`,
/// `__init__.py`, `pub use`) are chains of these.
#[derive(Debug, Clone)]
pub struct Reexport {
    pub name: Option<String>,
    pub module: String,
}

/// Everything one file contributes to the index.
pub struct FileArtifacts {
    pub nodes: Vec<Node>,
    /// (parent_id, child_id) structural containment.
    pub contains: Vec<(SymbolId, SymbolId)>,
    pub refs: Vec<RawRef>,
    pub imports: Vec<Import>,
    pub heritage: Vec<Heritage>,
    pub bindings: Vec<Binding>,
    pub reexports: Vec<Reexport>,
    /// HTML only: every `class`/`id` token the page references, resolved
    /// against CSS `Rule` nodes repo-wide by `resolve::resolve_style_refs`.
    pub style_refs: Vec<String>,
}

impl FileArtifacts {
    fn empty() -> Self {
        FileArtifacts {
            nodes: Vec::new(),
            contains: Vec::new(),
            refs: Vec::new(),
            imports: Vec::new(),
            heritage: Vec::new(),
            bindings: Vec::new(),
            reexports: Vec::new(),
            style_refs: Vec::new(),
        }
    }
}

/// A definition pulled straight from the query, before scoping/identity.
struct RawDef {
    kind: SymbolKind,
    name: String,
    start_byte: usize,
    end_byte: usize,
    start_line: u32,
    end_line: u32,
    /// For Go methods: the receiver type name. The method is not lexically
    /// nested inside its type, so identity synthesizes the parent scope —
    /// `func (s *Server) Start()` → `file#struct:Server/method:Start`.
    synthetic_parent: Option<String>,
}

pub fn extract(file: &str, lang: &Lang, source: &str) -> FileArtifacts {
    // HTML doesn't fit the "definitions + scope nesting" model at all — a page
    // isn't a bag of named functions, it's one document. Give it its own path
    // entirely rather than forcing the generic tags-query machinery to pretend
    // otherwise (see `extract_html`).
    if lang.name == "html" {
        return extract_html(file, lang, source);
    }

    let tree = match parse::parse(lang, source) {
        Some(t) => t,
        None => return FileArtifacts::empty(),
    };
    let q = lang.tags_query();
    let query = q.as_ref();
    let cap_names = query.capture_names();
    let src = source.as_bytes();

    // --- Pass 1: pull definitions, calls, imports, re-exports, heritage, and
    //     type bindings out of the query in one sweep. ---
    let mut defs: Vec<RawDef> = Vec::new();
    let mut refs: Vec<RawRef> = Vec::new();
    let mut imports: Vec<Import> = Vec::new();
    let mut heritage: Vec<Heritage> = Vec::new();
    let mut bindings: Vec<Binding> = Vec::new();
    let mut reexports: Vec<Reexport> = Vec::new();
    let mut cursor = QueryCursor::new();

    for m in cursor.matches(query, tree.root_node(), src) {
        if !predicates_satisfied(query, m.pattern_index, &m, src) {
            continue;
        }
        let mut name: Option<&str> = None;
        let mut target: Option<&str> = None;
        let mut module: Option<&str> = None;
        let mut receiver: Option<&str> = None;
        let mut recv_type: Option<&str> = None;
        let mut def_kind: Option<SymbolKind> = None;
        let mut def_node = None;
        let mut call_node = None;
        let mut is_method = false;
        let mut is_selfcall = false;
        let mut is_import = false;
        let mut is_reexport = false;
        let mut extends: Option<&str> = None;
        let mut implements: Option<&str> = None;
        let mut bind_var: Option<(&str, usize)> = None;
        let mut bind_field: Option<(&str, usize)> = None;
        let mut bind_ctor: Option<&str> = None;
        let mut bind_fn: Option<&str> = None;

        for cap in m.captures {
            // `.as_ref()` with an explicit `&str` target compiles whether
            // `capture_names()` yields `&[String]` (older tree-sitter) or
            // `&[&str]` (newer) — the API changed across versions.
            let cname: &str = cap_names[cap.index as usize].as_ref();
            match cname {
                "name" => name = cap.node.utf8_text(src).ok(),
                "target" => target = cap.node.utf8_text(src).ok(),
                "module" => module = cap.node.utf8_text(src).ok(),
                "receiver" => {
                    // Useful receivers: a plain name, the language's self
                    // reference, or a one-dot field path (`self.repo`) — those
                    // can match a type binding. Deeper chains stay None.
                    receiver = cap
                        .node
                        .utf8_text(src)
                        .ok()
                        .filter(|t| is_simple_receiver(t));
                }
                "ref.call" => call_node = Some(cap.node),
                "ref.method" => {
                    call_node = Some(cap.node);
                    is_method = true;
                }
                // Implicit-this call (Java `speak()` inside a class body).
                "ref.selfmethod" => {
                    call_node = Some(cap.node);
                    is_method = true;
                    is_selfcall = true;
                }
                "ref.import" => is_import = true,
                "ref.reexport" => is_reexport = true,
                "recv.type" => recv_type = cap.node.utf8_text(src).ok(),
                "heritage.extends" => extends = cap.node.utf8_text(src).ok(),
                "heritage.implements" => implements = cap.node.utf8_text(src).ok(),
                "bind.var" => {
                    bind_var = cap
                        .node
                        .utf8_text(src)
                        .ok()
                        .filter(|t| is_simple_receiver(t))
                        .map(|t| (t, cap.node.start_byte()));
                }
                "bind.field" => {
                    bind_field = cap
                        .node
                        .utf8_text(src)
                        .ok()
                        .map(|t| (t, cap.node.start_byte()));
                }
                "bind.ctor" => bind_ctor = cap.node.utf8_text(src).ok(),
                "bind.fn" => bind_fn = cap.node.utf8_text(src).ok(),
                _ => {
                    if let Some(kind_str) = cname.strip_prefix("def.") {
                        def_kind = SymbolKind::from_capture(kind_str);
                        def_node = Some(cap.node);
                    }
                }
            }
        }

        // Heritage rides along on def matches (and stands alone for Rust
        // `impl Trait for Type`). Subject = the @name in the same match.
        if let (Some(subject), Some(base)) =
            (name, extends.map(|b| (b, false)).or(implements.map(|b| (b, true))))
        {
            heritage.push(Heritage {
                subject: subject.to_string(),
                base: base.0.to_string(),
                implements: base.1,
            });
        }

        if let (Some(kind), Some(node)) = (def_kind, def_node) {
            defs.push(RawDef {
                kind,
                name: name.unwrap_or("").to_string(),
                start_byte: node.start_byte(),
                end_byte: node.end_byte(),
                start_line: node.start_position().row as u32,
                end_line: node.end_position().row as u32,
                synthetic_parent: recv_type.map(str::to_string),
            });
        } else if is_reexport {
            if let Some(m) = module {
                reexports.push(Reexport {
                    name: name.map(str::to_string),
                    module: m.to_string(),
                });
            }
        } else if is_import {
            // Go string literals carry their quotes; strip before storing.
            let module = module.map(|m| m.trim_matches('"').to_string());
            match name {
                Some(n) => imports.push(Import {
                    name: n.to_string(),
                    target: target.unwrap_or(n).to_string(),
                    module,
                }),
                // Go imports bind no symbol — the package binds by its last
                // path segment, and `pkg.Func()` resolves through it.
                None => {
                    if let Some(m) = module {
                        let pkg = m.rsplit('/').next().unwrap_or(&m).to_string();
                        if !pkg.is_empty() {
                            imports.push(Import {
                                name: pkg.clone(),
                                target: pkg,
                                module: Some(m),
                            });
                        }
                    }
                }
            }
        } else if let Some(node) = call_node {
            if let Some(n) = name {
                let receiver = if is_selfcall {
                    Some("this".to_string())
                } else {
                    receiver.map(str::to_string)
                };
                refs.push(RawRef {
                    name: n.to_string(),
                    site_byte: node.start_byte(),
                    file: file.to_string(),
                    lang: lang.name,
                    method: is_method,
                    receiver,
                });
            }
        } else if let (Some((var, site)), Some(ctor)) = (bind_var, bind_ctor) {
            // Rust's `Type::new()` pattern captures the fn name; only accept
            // conventional constructors there. Other languages have no bind.fn.
            if bind_fn.map_or(true, |f| f == "new") {
                bindings.push(Binding {
                    var: var.to_string(),
                    ctor: ctor.to_string(),
                    site_byte: site,
                });
            }
        } else if let (Some((field, site)), Some(ctor)) = (bind_field, bind_ctor) {
            // Class/struct field annotations type the receiver path the way
            // call sites spell it: `self.repo` / `this.repo`.
            let prefix = match lang.name {
                "javascript" | "typescript" | "tsx" | "java" => "this",
                _ => "self",
            };
            bindings.push(Binding {
                var: format!("{prefix}.{field}"),
                ctor: ctor.to_string(),
                site_byte: site,
            });
            // Java (and Go struct fields) are used bare: `repo.find()`, not
            // `this.repo.find()` — bind the plain name too.
            if matches!(lang.name, "java" | "go") {
                bindings.push(Binding {
                    var: field.to_string(),
                    ctor: ctor.to_string(),
                    site_byte: site,
                });
            }
        }
    }

    // Aliased imports also match the plain (no-alias) pattern, minting a bogus
    // fact that binds the *original* name. Drop those shadows.
    let aliased: Vec<(String, Option<String>)> = imports
        .iter()
        .filter(|i| i.name != i.target)
        .map(|i| (i.target.clone(), i.module.clone()))
        .collect();
    imports.retain(|i| {
        i.name != i.target || !aliased.iter().any(|(t, m)| *t == i.name && *m == i.module)
    });

    defs.retain(|d| !d.name.is_empty());
    // Parents before children: earlier start first, and on a tie the larger
    // (enclosing) span first. This makes the containment stack below correct.
    defs.sort_by(|a, b| {
        a.start_byte
            .cmp(&b.start_byte)
            .then(b.end_byte.cmp(&a.end_byte))
    });
    // Guard against a def node matching two query patterns: a duplicate would
    // mint a ghost `$1` sibling. Duplicates are adjacent after the sort.
    defs.dedup_by(|a, b| a.start_byte == b.start_byte && a.end_byte == b.end_byte);

    let n = defs.len();
    if n == 0 {
        return FileArtifacts {
            nodes: Vec::new(),
            contains: Vec::new(),
            refs,
            imports,
            heritage,
            bindings,
            reexports,
            style_refs: Vec::new(),
        };
    }

    // --- Pass 2: nesting via a containment stack. ---
    let mut parent_of: Vec<Option<usize>> = vec![None; n];
    let mut stack: Vec<usize> = Vec::new();
    for i in 0..n {
        while let Some(&top) = stack.last() {
            if defs[top].end_byte <= defs[i].start_byte {
                stack.pop(); // that scope has closed before this def starts
            } else {
                break;
            }
        }
        parent_of[i] = stack.last().copied();
        stack.push(i);
    }

    // --- Pass 3: kinds (relabel nested fns → methods), scopes, stable ids. ---
    let mut scopes: Vec<Vec<Segment>> = vec![Vec::new(); n];
    let mut kinds: Vec<SymbolKind> = vec![SymbolKind::Function; n];
    let mut ids: Vec<SymbolId> = vec![String::new(); n];
    // Disambiguation is per-parent: siblings share a name set. Synthetic
    // parents (Go receiver types) get their own scope key too.
    let mut sibling_used: HashMap<String, HashSet<String>> = HashMap::new();

    for i in 0..n {
        let mut kind = defs[i].kind;
        if let Some(p) = parent_of[i] {
            if kinds[p].is_container() && kind == SymbolKind::Function {
                kind = SymbolKind::Method;
            }
        }
        let parent_key = match (parent_of[i], &defs[i].synthetic_parent) {
            (Some(p), _) => format!("p{p}"),
            (None, Some(recv)) => format!("v{recv}"),
            (None, None) => "root".to_string(),
        };
        let used = sibling_used.entry(parent_key).or_default();
        // Disambiguate per (kind, name): `struct Foo` and `impl Foo` are
        // distinct ids already (`struct:Foo` vs `impl:Foo`) and must not
        // suffix each other. The tag prefix is stripped back off the result.
        let tagged = identity::disambiguate(
            &format!("{}:{}", kind.tag(), defs[i].name),
            used,
        );
        let uniq_name = tagged[kind.tag().len() + 1..].to_string();

        let mut scope = match parent_of[i] {
            Some(p) => scopes[p].clone(),
            None => Vec::new(),
        };
        // Go methods: nest under the receiver type even though the source
        // isn't lexically nested. `method_on_type` and `enclosing_class`
        // resolve the parent id to the real struct node in the same file.
        if scope.is_empty() {
            if let Some(recv) = &defs[i].synthetic_parent {
                scope.push(Segment { kind: SymbolKind::Struct, name: recv.clone() });
            }
        }
        scope.push(Segment { kind, name: uniq_name });
        ids[i] = identity::make_id(file, &scope);
        scopes[i] = scope;
        kinds[i] = kind;
    }

    // --- Pass 4: materialize nodes (with their code) + containment edges. ---
    let mut nodes = Vec::with_capacity(n);
    let mut contains = Vec::new();
    for i in 0..n {
        let d = &defs[i];
        let body = source.get(d.start_byte..d.end_byte).unwrap_or("").to_string();
        let signature = first_line(&body);
        let content_hash = hashing::hash_bytes(body.as_bytes());

        nodes.push(Node {
            id: ids[i].clone(),
            kind: kinds[i],
            name: d.name.clone(), // the real source name; id carries any $-suffix
            file: file.to_string(),
            span: Span {
                start_byte: d.start_byte,
                end_byte: d.end_byte,
                start_line: d.start_line,
                end_line: d.end_line,
            },
            signature,
            body,
            content_hash,
            lang: lang.name,
        });

        if let Some(p) = parent_of[i] {
            contains.push((ids[p].clone(), ids[i].clone()));
        }
    }

    FileArtifacts { nodes, contains, refs, imports, heritage, bindings, reexports, style_refs: Vec::new() }
}

/// HTML's whole model: one node for the page (it's a document, not a bag of
/// functions), plus two kinds of *real* cross-language edges gathered by
/// walking every attribute once:
///   - `class="x y"` / `id="z"` → style references, resolved against CSS
///     `Rule` nodes repo-wide by `resolve::resolve_style_refs` (every match
///     kept, since unlike a function call, several CSS rules legitimately
///     apply to the same element at once).
///   - recognized event-handler attributes (`onclick="handleClick()"`, …) →
///     an ordinary `RawRef` call site, resolved through the exact same
///     resolution rules as any other call. This only catches the common
///     `name(...)` shape in the attribute text — it does not parse arbitrary
///     JS expressions, and inline `<script>` bodies and `<script src>` are
///     not followed at all (that's real sub-language embedding, out of
///     scope for this pass).
fn extract_html(file: &str, lang: &Lang, source: &str) -> FileArtifacts {
    let tree = match parse::parse(lang, source) {
        Some(t) => t,
        None => return FileArtifacts::empty(),
    };
    let src = source.as_bytes();
    let root = tree.root_node();

    let page_name = std::path::Path::new(file)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file)
        .to_string();
    let scope = vec![Segment { kind: SymbolKind::Module, name: page_name.clone() }];
    let id = identity::make_id(file, &scope);
    let body = source.to_string();
    let content_hash = hashing::hash_bytes(body.as_bytes());
    let page_node = Node {
        id: id.clone(),
        kind: SymbolKind::Module,
        name: page_name,
        file: file.to_string(),
        span: Span {
            start_byte: root.start_byte(),
            end_byte: root.end_byte(),
            start_line: root.start_position().row as u32,
            end_line: root.end_position().row as u32,
        },
        signature: first_line(&body),
        body,
        content_hash,
        lang: lang.name,
    };

    let mut style_refs = Vec::new();
    let mut refs = Vec::new();
    walk_html_attrs(root, src, file, lang.name, &mut style_refs, &mut refs);
    style_refs.sort();
    style_refs.dedup();

    FileArtifacts {
        nodes: vec![page_node],
        contains: Vec::new(),
        refs,
        imports: Vec::new(),
        heritage: Vec::new(),
        bindings: Vec::new(),
        reexports: Vec::new(),
        style_refs,
    }
}

/// Inline event-handler attributes whose value is treated as a JS call.
const HTML_EVENT_ATTRS: &[&str] = &[
    "onclick", "ondblclick", "onchange", "oninput", "onsubmit", "onload",
    "onkeydown", "onkeyup", "onkeypress", "onmouseover", "onmouseout",
    "onmouseenter", "onmouseleave", "onfocus", "onblur",
];

/// Walk every `attribute` node in the tree once (no tags-query here — HTML
/// attribute matching needs the *name* of the attribute to decide what the
/// *value* means, which only a predicate could express awkwardly, and the
/// value then needs light parsing, not just a capture).
fn walk_html_attrs(
    node: TsNode,
    src: &[u8],
    file: &str,
    lang_name: &'static str,
    style_refs: &mut Vec<String>,
    refs: &mut Vec<RawRef>,
) {
    if node.kind() == "attribute" {
        let mut attr_name: Option<&str> = None;
        let mut attr_value: Option<(&str, usize)> = None;
        for i in 0..node.child_count() {
            let Some(child) = node.child(i) else { continue };
            match child.kind() {
                "attribute_name" => attr_name = child.utf8_text(src).ok(),
                "attribute_value" => {
                    attr_value = child.utf8_text(src).ok().map(|t| (t, child.start_byte()))
                }
                "quoted_attribute_value" => {
                    for j in 0..child.named_child_count() {
                        if let Some(inner) = child.named_child(j) {
                            if inner.kind() == "attribute_value" {
                                attr_value = inner.utf8_text(src).ok().map(|t| (t, inner.start_byte()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let (Some(name), Some((value, value_byte))) = (attr_name, attr_value) {
            match name {
                "class" => style_refs.extend(value.split_whitespace().map(str::to_string)),
                "id" => style_refs.push(value.to_string()),
                _ if HTML_EVENT_ATTRS.contains(&name) => {
                    if let Some(call_name) = leading_call_identifier(value) {
                        refs.push(RawRef {
                            name: call_name,
                            site_byte: value_byte,
                            file: file.to_string(),
                            lang: lang_name,
                            method: false,
                            receiver: None,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    let mut child = node.walk();
    for c in node.children(&mut child) {
        walk_html_attrs(c, src, file, lang_name, style_refs, refs);
    }
}

/// Pull `handleClick` out of `"handleClick()"`, `"return handleClick()"`, or
/// `"javascript:handleClick()"` — the common shapes inline handlers use.
/// Anything fancier (arrow functions, multiple statements) is beyond "light
/// parsing of an attribute string" and is deliberately left unresolved rather
/// than guessed at.
fn leading_call_identifier(attr_value: &str) -> Option<String> {
    let s = attr_value
        .trim()
        .trim_start_matches("javascript:")
        .trim_start_matches("return ")
        .trim_start();
    let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    if end == 0 || s[end..].trim_start().as_bytes().first() != Some(&b'(') {
        return None;
    }
    Some(s[..end].to_string())
}

/// Evaluate a match's `#eq?`/`#not-eq?` text predicates (the only ones any
/// `.scm` file here uses — e.g. HTML's "this attribute's name is literally
/// `id`", which no amount of grammar structure alone can express, since
/// `id="x"` and `class="x"` are shaped identically). Unknown predicates are
/// left unenforced rather than silently dropping every match.
fn predicates_satisfied(query: &Query, pattern_index: usize, m: &QueryMatch, src: &[u8]) -> bool {
    let text_of = |arg: &QueryPredicateArg| -> Option<String> {
        match arg {
            QueryPredicateArg::Capture(idx) => m
                .captures
                .iter()
                .find(|c| c.index == *idx)
                .and_then(|c| c.node.utf8_text(src).ok())
                .map(str::to_string),
            QueryPredicateArg::String(s) => Some(s.to_string()),
        }
    };
    for pred in query.general_predicates(pattern_index) {
        let is_eq = match pred.operator.as_ref() {
            "eq?" => true,
            "not-eq?" => false,
            _ => continue,
        };
        if pred.args.len() != 2 {
            continue;
        }
        let (a, b) = (text_of(&pred.args[0]), text_of(&pred.args[1]));
        if (a == b) != is_eq {
            return false;
        }
    }
    true
}

/// A receiver/binding path we can type: a bare identifier, `self`/`this`, or a
/// one-dot field access like `self.repo`. Deeper chains are beyond us (LSP
/// territory), so they fall back to capped name matching.
fn is_simple_receiver(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 48
        && t.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && t.chars().filter(|c| *c == '.').count() <= 1
        && !t.starts_with('.')
        && !t.ends_with('.')
}

/// The first line of a definition, trimmed and length-capped — a cheap
/// signature the agent can read without pulling the whole body.
fn first_line(body: &str) -> String {
    let line = body.lines().next().unwrap_or("").trim_end();
    let truncated: String = line.chars().take(200).collect();
    if truncated.len() < line.len() {
        format!("{truncated}…")
    } else {
        truncated
    }
}
