//! Turns a parsed file into symbol nodes, containment edges, and unresolved
//! facts (call sites, imports, re-exports, heritage, type bindings).
//!
//! One tags query collects every definition and reference. Nesting is derived
//! from span containment: definitions are sorted parents-first and walked with
//! a stack, and each definition's parent is the innermost open definition that
//! encloses it. The resulting scope chain is turned into a stable id by
//! `identity.rs`. No per-language AST traversal is involved.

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
    /// Byte offset of the callee's name token itself — exactly where a
    /// rename must splice (`site_byte` is the start of the whole call).
    pub name_byte: usize,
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
    /// Byte span of the innermost block (or branch) holding the binding;
    /// `(0, usize::MAX)` at module level. The resolver uses it to tell a
    /// binding that covers a call site from one in a sibling branch.
    pub block_start: usize,
    pub block_end: usize,
}

/// An import fact: this file binds `name`, optionally from a known module path.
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
    /// Start of the import statement — decides which node owns the import
    /// (usually the file's heading) when it becomes an IMPORTS edge.
    pub site_byte: usize,
    /// Byte offset of the imported symbol's name token (`x` in
    /// `from m import x as y`) — what a rename of that symbol rewrites.
    /// `None` when the statement names no symbol (Go package imports).
    pub name_byte: Option<usize>,
    /// The statement binds the module itself (`import a.b`, a Go package),
    /// not a symbol inside it.
    pub whole_module: bool,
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
    /// Span start *including* attachments (decorators, doc comments, export).
    start_byte: usize,
    /// Where the definition node itself starts.
    decl_byte: usize,
    /// Declared return type, normalized (see `Node::ret_type`).
    ret_type: String,
    end_byte: usize,
    start_line: u32,
    end_line: u32,
    /// For Go methods: the receiver type name. The method is not lexically
    /// nested inside its type, so identity synthesizes the parent scope —
    /// `func (s *Server) Start()` → `file#struct:Server/method:Start`.
    synthetic_parent: Option<String>,
}

pub fn extract(file: &str, lang: &Lang, source: &str) -> FileArtifacts {
    // HTML is extracted as a single page node, not through the tags query
    // (see `extract_html`).
    if lang.name == "html" {
        return extract_html(file, lang, source);
    }

    let tree = match parse::parse(lang, source) {
        Some(t) => t,
        None => return extract_text(file, source),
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
        let mut name_byte: Option<usize> = None;
        let mut target_byte: Option<usize> = None;
        let mut module: Option<&str> = None;
        let mut receiver: Option<&str> = None;
        let mut recv_type: Option<&str> = None;
        let mut def_kind: Option<SymbolKind> = None;
        let mut def_node = None;
        let mut call_node = None;
        let mut is_method = false;
        let mut is_selfcall = false;
        let mut is_import = false;
        let mut import_byte = 0usize;
        let mut is_reexport = false;
        let mut extends: Option<&str> = None;
        let mut implements: Option<&str> = None;
        let mut bind_var: Option<(&str, usize, TsNode)> = None;
        let mut bind_clear: Option<(&str, usize, TsNode)> = None;
        let mut bind_field: Option<(&str, usize, TsNode)> = None;
        let mut whole_module = false;
        let mut bind_ctor: Option<&str> = None;
        let mut bind_fn: Option<&str> = None;
        let mut bind_value: Option<TsNode> = None;

        for cap in m.captures {
            // `.as_ref()` with an explicit `&str` target compiles whether
            // `capture_names()` yields `&[String]` or `&[&str]`, which differs
            // between tree-sitter versions.
            let cname: &str = cap_names[cap.index as usize].as_ref();
            match cname {
                "name" => {
                    name = cap.node.utf8_text(src).ok();
                    name_byte = Some(cap.node.start_byte());
                }
                "target" => {
                    target = cap.node.utf8_text(src).ok();
                    target_byte = Some(cap.node.start_byte());
                }
                "module" => module = cap.node.utf8_text(src).ok(),
                "receiver" => {
                    // Only simple receivers (see `is_simple_receiver`) can
                    // match a type binding; anything else stays None.
                    receiver = match cap.node.utf8_text(src).ok() {
                        Some("super()") | Some("super") => Some("super"),
                        t => t.filter(|t| is_simple_receiver(t)),
                    };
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
                "ref.import" => {
                    is_import = true;
                    import_byte = cap.node.start_byte();
                }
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
                        .map(|t| (t, cap.node.start_byte(), cap.node));
                }
                "bind.clear" => {
                    bind_clear = cap
                        .node
                        .utf8_text(src)
                        .ok()
                        .filter(|t| is_simple_receiver(t) && !matches!(*t, "self" | "cls"))
                        .map(|t| (t, cap.node.start_byte(), cap.node));
                }
                "bind.field" => {
                    bind_field = cap
                        .node
                        .utf8_text(src)
                        .ok()
                        .map(|t| (t, cap.node.start_byte(), cap.node));
                }
                "import.whole" => whole_module = true,
                "bind.ctor" => bind_ctor = cap.node.utf8_text(src).ok(),
                "bind.value" => bind_value = Some(cap.node),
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
            let outer = attached_extent(node, src);
            let name = match (kind, name) {
                (SymbolKind::Rule, Some(sel)) => css_rule_name(sel),
                (_, n) => n.unwrap_or("").to_string(),
            };
            defs.push(RawDef {
                kind,
                name,
                start_byte: outer.start_byte,
                decl_byte: node.start_byte(),
                ret_type: declared_return_type(node, src),
                end_byte: outer.end_byte,
                start_line: outer.start_row,
                end_line: outer.end_row,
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
                    site_byte: import_byte,
                    name_byte: target_byte.or(name_byte),
                    whole_module,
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
                                site_byte: import_byte,
                                name_byte: None,
                                whole_module: true,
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
                    name_byte: name_byte.unwrap_or(node.start_byte()),
                });
            }
        } else if let Some((var, site, node)) = bind_clear {
            // A rebinding whose type cannot be read (an untyped parameter, a
            // loop, tuple or `with … as` target): it hides any outer binding.
            let (block_start, block_end) = enclosing_block(node);
            bindings.push(Binding {
                var: var.to_string(),
                ctor: "~".to_string(),
                site_byte: site,
                block_start,
                block_end,
            });
        } else if let (Some((var, site, node)), None, Some(value)) = (bind_var, bind_ctor, bind_value) {
            // Every assignment: the type it gives the name, derived from the
            // value (`~` marks derived — an explicit annotation or constructor
            // at the same site wins); `~` alone means "type now unknown", so a
            // reassignment never leaves a stale type behind.
            let (block_start, block_end) = enclosing_block(node);
            bindings.push(Binding {
                var: var.to_string(),
                ctor: format!("~{}", derive_type_source(value, src)),
                site_byte: site,
                block_start,
                block_end,
            });
        } else if let (Some((var, site, node)), Some(ctor)) = (bind_var, bind_ctor) {
            // Rust's `Type::new()` pattern captures the fn name; only accept
            // conventional constructors there. Other languages have no bind.fn.
            if bind_fn.map_or(true, |f| f == "new") {
                let (block_start, block_end) = enclosing_block(node);
                bindings.push(Binding {
                    var: var.to_string(),
                    ctor: ctor.to_string(),
                    site_byte: site,
                    block_start,
                    block_end,
                });
            }
        } else if let (Some((field, site, node)), Some(ctor)) = (bind_field, bind_ctor) {
            // Class/struct field annotations type the receiver path the way
            // call sites spell it: `self.repo` / `this.repo`.
            let prefix = match lang.name {
                "javascript" | "typescript" | "tsx" | "java" => "this",
                _ => "self",
            };
            let (block_start, block_end) = enclosing_block(node);
            bindings.push(Binding {
                var: format!("{prefix}.{field}"),
                ctor: ctor.to_string(),
                site_byte: site,
                block_start,
                block_end,
            });
            // Java (and Go struct fields) are used bare: `repo.find()`, not
            // `this.repo.find()` — bind the plain name too.
            if matches!(lang.name, "java" | "go") {
                bindings.push(Binding {
                    var: field.to_string(),
                    ctor: ctor.to_string(),
                    site_byte: site,
                    block_start,
                    block_end,
                });
            }
        }
    }

    // A call matched both as a bare call and as a method call (Rust
    // `Type::f()`): keep the method form, which carries the receiver.
    let method_sites: HashSet<(usize, usize)> =
        refs.iter().filter(|r| r.method).map(|r| (r.site_byte, r.name_byte)).collect();
    refs.retain(|r| r.method || !method_sites.contains(&(r.site_byte, r.name_byte)));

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
    // On a tie, the more specific kind sorts first so dedup keeps it: a
    // declarator captured both as a constant and as an arrow function is a
    // function; a Go `type X struct{}` is a struct, not a type alias.
    defs.sort_by(|a, b| {
        a.start_byte
            .cmp(&b.start_byte)
            .then(b.end_byte.cmp(&a.end_byte))
            .then(generic_rank(a.kind).cmp(&generic_rank(b.kind)))
    });
    // Guard against a def node matching two query patterns: a duplicate would
    // mint a ghost `$1` sibling. Duplicates are adjacent after the sort.
    defs.dedup_by(|a, b| a.start_byte == b.start_byte && a.end_byte == b.end_byte);

    let n = defs.len();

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
    let mut nodes = Vec::with_capacity(n + 3);
    let mut contains = Vec::new();
    for i in 0..n {
        let d = &defs[i];
        let body = source.get(d.start_byte..d.end_byte).unwrap_or("").to_string();
        // The signature is the declaration line, not a decorator or doc
        // comment that now leads the body.
        let signature = first_line(source.get(d.decl_byte..d.end_byte).unwrap_or(""));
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
            decl_byte: d.decl_byte,
            ret_type: d.ret_type.clone(),
            content_hash,
            lang: lang.name,
        });

        if let Some(p) = parent_of[i] {
            contains.push((ids[p].clone(), ids[i].clone()));
        }
    }

    // --- Pass 5: the code no symbol owns — heading + loose regions — and the
    //     File box everything top-level sits in. ---
    let top: Vec<TopItem> = (0..n)
        .filter(|&i| parent_of[i].is_none())
        .map(|i| TopItem {
            start: defs[i].start_byte,
            end: defs[i].end_byte,
            anchor: ids[i].split_once('#').map_or("", |(_, c)| c).replace('/', "."),
            id: ids[i].clone(),
        })
        .collect();
    let (regions, top_order) = build_regions(file, lang, source, tree.root_node(), &top);
    let file_node = file_node(file, lang.name, source, false);
    for id in &top_order {
        contains.push((file_node.id.clone(), id.clone()));
    }
    nodes.extend(regions);
    nodes.push(file_node);

    FileArtifacts { nodes, contains, refs, imports, heritage, bindings, reexports, style_refs: Vec::new() }
}

/// A top-level definition, as seen by the region builder.
struct TopItem {
    start: usize,
    end: usize,
    /// The id's scope chain, `/` flattened to `.` — what a following loose
    /// region is named after (`loose:after:fn:run`).
    anchor: String,
    id: SymbolId,
}

/// A definition's full extent once its attachments are counted.
struct Extent {
    start_byte: usize,
    end_byte: usize,
    start_row: u32,
    end_row: u32,
}

/// Grow a definition node to include what belongs to it but sits outside the
/// node itself, so editing or deleting the symbol moves them together:
///   * wrappers that exist only to modify it — Python `decorated_definition`,
///     JS/TS `export` / `export default`, and the `const x = () => …;`
///     declaration around a single arrow-function declarator;
///   * attachments directly above it with no blank line between — comments
///     (doc comments), TS decorators, Rust `#[...]` attributes, Java
///     annotations that the grammar left as siblings.
fn attached_extent(node: TsNode, src: &[u8]) -> Extent {
    let mut cur = node;
    while let Some(p) = cur.parent() {
        let only_modifiers = |p: TsNode| -> bool {
            (0..p.named_child_count())
                .filter_map(|i| p.named_child(i))
                .all(|c| c.id() == cur.id() || matches!(c.kind(), "decorator" | "comment"))
        };
        let wraps = match p.kind() {
            "decorated_definition" => true,
            "export_statement" => only_modifiers(p),
            "lexical_declaration" | "variable_declaration" => p.named_child_count() == 1,
            _ => false,
        };
        if !wraps {
            break;
        }
        cur = p;
    }

    let mut start = cur.start_byte();
    let mut start_row = cur.start_position().row;
    let mut sib = cur.prev_sibling();
    while let Some(s) = sib {
        let kind = s.kind();
        let comment = is_comment_kind(kind);
        let attachment = comment
            || matches!(kind, "decorator" | "attribute_item" | "annotation" | "marker_annotation");
        if !attachment {
            break;
        }
        // Directly above (or on the same line): a blank line breaks the bond.
        if s.end_position().row + 1 < start_row {
            break;
        }
        if comment {
            let text = s.utf8_text(src).unwrap_or("");
            // Inner docs (`//!`, `/*!`) document the enclosing module.
            if text.starts_with("//!") || text.starts_with("/*!") {
                break;
            }
            // A trailing comment on the previous statement's line isn't ours.
            if let Some(before) = s.prev_sibling() {
                if before.end_position().row == s.start_position().row {
                    break;
                }
            }
        }
        start = s.start_byte();
        start_row = s.start_position().row;
        sib = s.prev_sibling();
    }

    Extent {
        start_byte: start,
        end_byte: cur.end_byte(),
        start_row: start_row as u32,
        end_row: cur.end_position().row as u32,
    }
}

/// A CSS rule's name: the first class or id in its first selector, else the
/// selector text itself. Class/id names are what HTML `class=`/`id=` match.
fn css_rule_name(selector: &str) -> String {
    let bytes = selector.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'.' || b == b'#' {
            let rest = &selector[i + 1..];
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_'))
                .unwrap_or(rest.len());
            if end > 0 {
                return rest[..end].to_string();
            }
        }
    }
    selector.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Catch-all kinds lose ties to specific ones (lower = preferred).
fn generic_rank(kind: SymbolKind) -> u8 {
    match kind {
        SymbolKind::Constant | SymbolKind::TypeAlias => 1,
        _ => 0,
    }
}

/// What an assigned value says about its type, as a resolvable source:
/// `Foo(..)` / `new Foo()` / `foo()` → `Foo` / `foo` (a class, or a function
/// whose declared return type the resolver reads), `Foo.make()` /
/// `Foo::open()?` → `Foo.make`, `self.load()` → `self.load`, SQLAlchemy
/// `User.query….get/first(..)` and `db.session.get(User, ..)` → `User`.
/// Anything else → empty (the name's type becomes unknown).
fn derive_type_source(value: TsNode, src: &[u8]) -> String {
    let mut v = value;
    // unwrap `await x`, `x?`, `(x)`
    for _ in 0..3 {
        match v.kind() {
            "await" | "await_expression" | "try_expression" | "parenthesized_expression" => {
                match v.named_child(0) {
                    Some(inner) => v = inner,
                    None => break,
                }
            }
            _ => break,
        }
    }
    let text = |n: TsNode| n.utf8_text(src).unwrap_or("").to_string();
    match v.kind() {
        "new_expression" | "object_creation_expression" => v
            .child_by_field_name("constructor")
            .or_else(|| v.child_by_field_name("type"))
            .map(text)
            .filter(|t| t.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .unwrap_or_default(),
        "call" | "call_expression" => {
            let Some(func) = v.child_by_field_name("function") else { return String::new() };
            let f = text(func);
            let ident = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
            if ident(&f) {
                return f;
            }
            // SQLAlchemy: Model.query.<chain>.get/first/one(...) returns a Model
            if let Some((model, rest)) = f.split_once(".query.") {
                let last = rest.rsplit('.').next().unwrap_or("");
                if ident(model)
                    && model.chars().next().map_or(false, char::is_uppercase)
                    && matches!(last, "get" | "get_or_404" | "first" | "first_or_404" | "one" | "one_or_none")
                {
                    return model.to_string();
                }
            }
            if f == "db.session.get" {
                if let Some(first) = v.child_by_field_name("arguments").and_then(|a| a.named_child(0)) {
                    let t = text(first);
                    if ident(&t) {
                        return t;
                    }
                }
            }
            let parts: Vec<&str> = f.split(|c| c == '.' || c == ':').filter(|p| !p.is_empty()).collect();
            if let [recv, method] = parts.as_slice() {
                if ident(recv) && ident(method) {
                    return format!("{recv}.{method}");
                }
            }
            String::new()
        }
        _ => String::new(),
    }
}

/// The declared return type of a function/method definition node, reduced to
/// a single type name, or empty. Reads the grammar's return-type field
/// (Python/TS/Rust `return_type`, Go `result`, Java/C `type`); for
/// `const f = (): T => …` it looks inside the arrow function.
fn declared_return_type(def: TsNode, src: &[u8]) -> String {
    let field = |n: TsNode| -> Option<String> {
        ["return_type", "result"]
            .iter()
            .find_map(|f| n.child_by_field_name(f))
            .or_else(|| match n.kind() {
                "method_declaration" | "function_definition" if n.child_by_field_name("type").is_some() => {
                    n.child_by_field_name("type")
                }
                _ => None,
            })
            .and_then(|t| t.utf8_text(src).ok())
            .map(str::to_string)
    };
    let raw = field(def).or_else(|| {
        def.child_by_field_name("value")
            .filter(|v| matches!(v.kind(), "arrow_function" | "function_expression" | "function"))
            .and_then(field)
    });
    raw.map(|t| normalize_type(&t)).unwrap_or_default()
}

/// `-> Optional[User]`, `: Promise<User>`, `Result<Graph, E>`, `*User`,
/// `&'a mut Index`, `"User"` → the one type name inside; empty when the type
/// is a collection, a union, or anything that isn't one plain name.
pub fn normalize_type(t: &str) -> String {
    let mut s = t.trim().trim_start_matches("->").trim_start_matches(':').trim().to_string();
    for _ in 0..4 {
        let trimmed = s
            .trim()
            .trim_start_matches('&')
            .trim_start_matches('*')
            .trim_start_matches("mut ")
            .trim_matches(|c| c == '"' || c == '\'')
            .trim()
            .to_string();
        let trimmed = match trimmed.strip_prefix('\'') {
            // a Rust lifetime: `&'a T`
            Some(rest) => rest.splitn(2, ' ').nth(1).unwrap_or("").to_string(),
            None => trimmed,
        };
        let mut next = trimmed.clone();
        for wrapper in ["Optional[", "Option<", "Result<", "Box<", "Arc<", "Rc<", "Promise<", "Awaitable[", "Ref<", "RefMut<"] {
            if let Some(inner) = trimmed.strip_prefix(wrapper) {
                let close = if wrapper.ends_with('[') { ']' } else { '>' };
                let inner = inner.strip_suffix(close).unwrap_or(inner);
                // first type argument only (`Result<T, E>` → `T`)
                let mut depth = 0;
                let mut end = inner.len();
                for (i, c) in inner.char_indices() {
                    match c {
                        '<' | '[' | '(' => depth += 1,
                        '>' | ']' | ')' => depth -= 1,
                        ',' if depth == 0 => {
                            end = i;
                            break;
                        }
                        _ => {}
                    }
                }
                next = inner[..end].to_string();
                break;
            }
        }
        if next == s {
            break;
        }
        s = next;
    }
    let s = s.trim().trim_end_matches(" | None").trim();
    let last = s.rsplit(|c| c == '.' || c == ':').next().unwrap_or(s);
    if !last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_') && last.chars().next().map_or(false, |c| c.is_alphabetic() || c == '_') {
        last.to_string()
    } else {
        String::new()
    }
}

/// Node kinds that open a block or branch for binding scope purposes.
const BLOCK_KINDS: &[&str] = &[
    "block",
    "statement_block",
    "if_statement",
    "else_clause",
    "for_statement",
    "for_in_statement",
    "while_statement",
    "do_statement",
    "switch_case",
    "switch_default",
    "switch_block_statement_group",
    "switch_rule",
    "expression_case",
    "type_case",
    "default_case",
    "communication_case",
    "match_arm",
    "case_clause",
];

/// The byte span of the innermost block or branch containing `node`, or
/// `(0, usize::MAX)` when there is none (module level).
fn enclosing_block(node: TsNode) -> (usize, usize) {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if BLOCK_KINDS.contains(&p.kind()) {
            return (p.start_byte(), p.end_byte());
        }
        cur = p.parent();
    }
    (0, usize::MAX)
}

fn is_comment_kind(kind: &str) -> bool {
    matches!(kind, "comment" | "line_comment" | "block_comment")
}

/// Does this top-level syntax unit belong in a file's heading — the imports /
/// package / include block, plus docstrings, directives and comments around
/// it? Anything else at top level is loose code.
fn is_heading_unit(lang: &str, node: TsNode, src: &[u8]) -> bool {
    let kind = node.kind();
    if is_comment_kind(kind) {
        return true;
    }
    let text = node.utf8_text(src).unwrap_or("");
    // A bare string statement: a docstring or a directive like "use strict".
    let is_string_stmt = || {
        kind == "expression_statement" && text.trim_start().starts_with(['"', '\''])
    };
    match lang {
        "python" => {
            matches!(kind, "import_statement" | "import_from_statement" | "future_import_statement")
                || is_string_stmt()
        }
        "javascript" | "typescript" | "tsx" => {
            matches!(kind, "import_statement" | "hash_bang_line") || is_string_stmt()
        }
        "rust" => matches!(
            kind,
            "use_declaration" | "extern_crate_declaration" | "inner_attribute_item"
        ),
        "go" => matches!(kind, "package_clause" | "import_declaration"),
        "java" => matches!(kind, "package_declaration" | "import_declaration"),
        "c" => match kind {
            "preproc_include" | "preproc_call" => true,
            // Include guard: `#ifndef X` / `#define X` with no value.
            "#ifndef" | "#ifdef" => true,
            "preproc_def" => node.child_by_field_name("value").is_none(),
            "identifier" => node
                .parent()
                .map_or(false, |p| matches!(p.kind(), "preproc_ifdef" | "preproc_ifndef")),
            _ => false,
        },
        "css" => matches!(kind, "import_statement" | "charset_statement"),
        _ => false,
    }
}

/// Collect the maximal syntax units lying entirely inside `[lo, hi)`,
/// descending into any node that straddles the boundary (a C include guard
/// wrapping the whole file, a class whose methods were extracted but whose
/// braces were not).
fn units_in<'t>(node: TsNode<'t>, lo: usize, hi: usize, out: &mut Vec<(usize, usize, TsNode<'t>)>) {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let (cs, ce) = (child.start_byte(), child.end_byte());
        if ce <= lo || cs >= hi || cs == ce {
            continue;
        }
        if cs >= lo && ce <= hi {
            out.push((cs, ce, child));
        } else if child.child_count() > 0 {
            units_in(child, lo, hi, out);
        } else {
            out.push((cs.max(lo), ce.min(hi), child));
        }
    }
}

/// Partition everything outside the top-level definitions into one heading
/// (the leading run of heading units) and one loose region per remaining
/// stretch between definitions. Whitespace separates regions and belongs to
/// none. Returns the region nodes and every top-level id in file order.
fn build_regions(
    file: &str,
    lang: &Lang,
    source: &str,
    root: TsNode,
    top: &[TopItem],
) -> (Vec<Node>, Vec<SymbolId>) {
    let src = source.as_bytes();
    let mut items: Vec<&TopItem> = top.iter().collect();
    items.sort_by_key(|t| t.start);

    // Gaps between definitions, in order, each tagged with what precedes it.
    let mut gaps: Vec<(usize, usize, Option<usize>)> = Vec::new(); // (lo, hi, prev item)
    let mut pos = 0usize;
    for (k, it) in items.iter().enumerate() {
        if it.start > pos {
            gaps.push((pos, it.start, if k == 0 { None } else { Some(k - 1) }));
        }
        pos = pos.max(it.end);
    }
    if pos < src.len() {
        gaps.push((pos, src.len(), if items.is_empty() { None } else { Some(items.len() - 1) }));
    }

    let mut regions: Vec<Node> = Vec::new();
    // (start byte, id) of every top-level element, for file-order output.
    let mut order: Vec<(usize, SymbolId)> = items.iter().map(|t| (t.start, t.id.clone())).collect();
    let mut have_heading = false;

    for (gi, &(lo, hi, prev)) in gaps.iter().enumerate() {
        let mut units = Vec::new();
        units_in(root, lo, hi, &mut units);
        // Some grammars (Go) make statement-ending newlines real tokens;
        // whitespace is never a unit, it only separates them.
        units.retain(|u| src[u.0..u.1].iter().any(|b| !b.is_ascii_whitespace()));
        units.sort_by_key(|u| u.0);
        // Leading/trailing whitespace the grammar didn't wrap is not a unit,
        // so empty gaps simply produce nothing.
        if units.is_empty() {
            continue;
        }

        let mut rest = &units[..];
        if gi == 0 && prev.is_none() {
            let lead = units
                .iter()
                .take_while(|u| is_heading_unit(lang.name, u.2, src))
                .count();
            if lead > 0 {
                let (s, e) = (units[0].0, units[lead - 1].1);
                let id = format!("{file}#heading");
                regions.push(region_node(&id, SymbolKind::Heading, "heading", file, lang, source, s, e));
                order.push((s, id));
                have_heading = true;
                rest = &units[lead..];
            }
        }
        if rest.is_empty() {
            continue;
        }

        let (s, e) = (rest[0].0, rest[rest.len() - 1].1);
        let anchor = match prev {
            Some(k) => format!("after:{}", items[k].anchor),
            None if have_heading => "after:heading".to_string(),
            None => "top".to_string(),
        };
        let id = format!("{file}#loose:{anchor}");
        regions.push(region_node(&id, SymbolKind::Loose, "loose", file, lang, source, s, e));
        order.push((s, id));
    }

    order.sort();
    (regions, order.into_iter().map(|(_, id)| id).collect())
}

#[allow(clippy::too_many_arguments)]
fn region_node(
    id: &str,
    kind: SymbolKind,
    name: &str,
    file: &str,
    lang: &Lang,
    source: &str,
    start: usize,
    end: usize,
) -> Node {
    let body = source.get(start..end).unwrap_or("").to_string();
    let signature = first_line(body.lines().find(|l| !l.trim().is_empty()).unwrap_or(""));
    Node {
        id: id.to_string(),
        kind,
        name: name.to_string(),
        file: file.to_string(),
        span: Span {
            start_byte: start,
            end_byte: end,
            start_line: line_of(source, start),
            end_line: line_of(source, end.saturating_sub(1).max(start)),
        },
        signature,
        content_hash: hashing::hash_bytes(body.as_bytes()),
        body,
        decl_byte: start,
        ret_type: String::new(),
        lang: lang.name,
    }
}

/// 0-based line number of a byte offset.
fn line_of(source: &str, byte: usize) -> u32 {
    let b = byte.min(source.len());
    source.as_bytes()[..b].iter().filter(|&&c| c == b'\n').count() as u32
}

/// The File box. A parsed file is a pure container — its text lives in its
/// children — so `body` stays empty and only the whole-file hash is kept.
/// With `carries_text`, the node instead holds the whole text as its body
/// (used for files that are not parsed).
pub fn file_node(file: &str, lang: &'static str, source: &str, carries_text: bool) -> Node {
    let name = file.rsplit('/').next().unwrap_or(file).to_string();
    let lines = source.lines().count();
    let signature = if carries_text {
        first_line(source.lines().find(|l| !l.trim().is_empty()).unwrap_or(""))
    } else {
        format!("{lang} file, {lines} lines")
    };
    Node {
        id: file.to_string(),
        kind: SymbolKind::File,
        name,
        file: file.to_string(),
        span: Span {
            start_byte: 0,
            end_byte: source.len(),
            start_line: 0,
            end_line: line_of(source, source.len().saturating_sub(1)),
        },
        signature,
        content_hash: hashing::hash_bytes(source.as_bytes()),
        body: if carries_text { source.to_string() } else { String::new() },
        decl_byte: 0,
        ret_type: String::new(),
        lang,
    }
}

/// Text files without a grammar, and files that fail to parse, become a single
/// File node whose body is the whole text.
pub fn extract_text(file: &str, source: &str) -> FileArtifacts {
    let mut art = FileArtifacts::empty();
    art.nodes.push(file_node(file, crate::lang::TEXT_LANG, source, true));
    art
}

/// Binary or oversized files: present in the skeleton, content not loaded.
pub fn extract_opaque(file: &str, size: u64) -> FileArtifacts {
    let mut node = file_node(file, crate::lang::OPAQUE_LANG, "", false);
    node.signature = format!("binary or large file, {size} bytes (content not loaded)");
    let mut art = FileArtifacts::empty();
    art.nodes.push(node);
    art
}

/// Extracts an HTML file as one Module node for the page inside its File node,
/// plus references gathered from attributes:
///   - `class="x y"` / `id="z"` tokens become `style_refs`, resolved against
///     CSS `Rule` nodes by `resolve::resolve_style_refs`.
///   - known event-handler attributes (`onclick="handleClick()"`, ...) become
///     ordinary `RawRef` call sites. Only the leading `name(...)` shape is
///     recognized; `<script>` bodies and `<script src>` are not followed.
fn extract_html(file: &str, lang: &Lang, source: &str) -> FileArtifacts {
    let tree = match parse::parse(lang, source) {
        Some(t) => t,
        None => return extract_text(file, source),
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
        decl_byte: root.start_byte(),
        ret_type: String::new(),
        content_hash,
        lang: lang.name,
    };

    let mut style_refs = Vec::new();
    let mut refs = Vec::new();
    walk_html_attrs(root, src, file, lang.name, &mut style_refs, &mut refs);
    style_refs.sort();
    style_refs.dedup();

    let file_box = file_node(file, lang.name, source, false);
    let contains = vec![(file_box.id.clone(), page_node.id.clone())];
    FileArtifacts {
        nodes: vec![page_node, file_box],
        contains,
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

/// Recursively visits every `attribute` node, collecting `class`/`id` tokens
/// into `style_refs` and event-handler calls into `refs`.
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
                            name_byte: value_byte + value.len() - value.trim_start().len(),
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

/// Returns `handleClick` for `"handleClick()"`, `"return handleClick()"`, or
/// `"javascript:handleClick()"`. Any other shape returns `None`.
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

/// Evaluates a match's `#eq?`/`#not-eq?` text predicates, the only ones the
/// `.scm` queries use. Other predicates, and ones without exactly two
/// arguments, are ignored rather than failing the match.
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

/// Whether a receiver or binding path is simple enough to type: a non-empty
/// identifier or dotted path (`self.repo`) of at most 48 characters and four
/// dots, with no leading or trailing dot.
fn is_simple_receiver(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 48
        && t.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && t.chars().filter(|c| *c == '.').count() <= 4
        && !t.starts_with('.')
        && !t.ends_with('.')
}

/// The first line of `body` with trailing whitespace removed, capped at 200
/// characters (an ellipsis marks truncation). Used as a node's signature.
fn first_line(body: &str) -> String {
    let line = body.lines().next().unwrap_or("").trim_end();
    let truncated: String = line.chars().take(200).collect();
    if truncated.len() < line.len() {
        format!("{truncated}…")
    } else {
        truncated
    }
}
