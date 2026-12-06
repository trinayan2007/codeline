//! Language registry: extension → grammar + tags query.
//!
//! Adding a language is two steps:
//!   1. drop a `queries/<lang>.scm` tags file next to the others,
//!   2. add a `Lang` entry below with its extensions and grammar constructor.
//!
//! Main capture conventions (full list in `queries/python.scm`):
//!   * `@name`            — the identifier of the definition or call.
//!   * `@def.<kind>`      — a definition node; `<kind>` maps via `SymbolKind::from_capture`.
//!   * `@ref.call`        — a call site (callee identifier is the `@name` in the match).

use std::path::Path;
use std::sync::Arc;

use once_cell::sync::OnceCell;
use tree_sitter::{Language, Query};

/// A supported language and everything needed to index it.
pub struct Lang {
    pub name: &'static str,
    /// Extensions (without the dot) that map to this language.
    pub extensions: &'static [&'static str],
    /// Grammar constructor.
    language: fn() -> Language,
    /// Source of the tags query (embedded at compile time).
    query_src: &'static str,
    /// Tags query, compiled on first use and cached for the process.
    compiled: OnceCell<Arc<Query>>,
}

impl Lang {
    pub fn language(&self) -> Language {
        (self.language)()
    }

    /// The compiled tags query. Panics if the query source is invalid.
    pub fn tags_query(&self) -> Arc<Query> {
        self.compiled
            .get_or_init(|| {
                let q = Query::new(&self.language(), self.query_src)
                    .unwrap_or_else(|e| panic!("bad tags query for {}: {e:?}", self.name));
                Arc::new(q)
            })
            .clone()
    }
}

/// The registry. Order does not matter; lookup is by extension.
///
/// Owned array (not `&[Lang]`): a static may *contain* interior mutability
/// (the `OnceCell`s), but a static reference may not *borrow* a temporary that
/// has it (E0492).
static REGISTRY: [Lang; 10] = [
    Lang {
        name: "python",
        extensions: &["py", "pyi"],
        language: tree_sitter_python::language,
        query_src: include_str!("../queries/python.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "javascript",
        extensions: &["js", "jsx", "mjs", "cjs"],
        language: tree_sitter_javascript::language,
        query_src: include_str!("../queries/javascript.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "typescript",
        extensions: &["ts", "mts", "cts"],
        language: tree_sitter_typescript::language_typescript,
        query_src: include_str!("../queries/typescript.scm"),
        compiled: OnceCell::new(),
    },
    // .tsx uses the TSX grammar, which adds JSX syntax. It shares TypeScript's
    // non-JSX node types, so the same tags query applies.
    Lang {
        name: "tsx",
        extensions: &["tsx"],
        language: tree_sitter_typescript::language_tsx,
        query_src: include_str!("../queries/typescript.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "rust",
        extensions: &["rs"],
        language: tree_sitter_rust::language,
        query_src: include_str!("../queries/rust.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "go",
        extensions: &["go"],
        language: tree_sitter_go::language,
        query_src: include_str!("../queries/go.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "java",
        extensions: &["java"],
        language: tree_sitter_java::language,
        query_src: include_str!("../queries/java.scm"),
        compiled: OnceCell::new(),
    },
    Lang {
        name: "c",
        extensions: &["c", "h"],
        language: tree_sitter_c::language,
        query_src: include_str!("../queries/c.scm"),
        compiled: OnceCell::new(),
    },
    // HTML has no tags query: `extract::extract_html` walks the tree directly.
    // Calling `tags_query()` on it would panic.
    Lang {
        name: "html",
        extensions: &["html", "htm"],
        language: tree_sitter_html::language,
        query_src: "",
        compiled: OnceCell::new(),
    },
    Lang {
        name: "css",
        extensions: &["css"],
        language: tree_sitter_css::language,
        query_src: include_str!("../queries/css.scm"),
        compiled: OnceCell::new(),
    },
];

/// Detect the language of a path by its extension. `None` = not indexable.
pub fn detect(path: &Path) -> Option<&'static Lang> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    REGISTRY
        .iter()
        .find(|l| l.extensions.iter().any(|e| *e == ext))
}

/// Every extension the registry knows about — used to pre-filter the walk.
pub fn known_extensions() -> impl Iterator<Item = &'static str> {
    REGISTRY.iter().flat_map(|l| l.extensions.iter().copied())
}

/// Look a language up by its registry name — used when loading a persisted
/// snapshot to re-intern `lang` strings back to `&'static str`.
pub fn by_name(name: &str) -> Option<&'static Lang> {
    REGISTRY.iter().find(|l| l.name == name)
}

/// Pseudo-language of a directory node.
pub const DIR_LANG: &str = "dir";
/// Pseudo-language of a file no grammar parses, whose text is loaded into
/// its File node (`.md`, `.yaml`, `.toml`, `.sql`, unsupported languages…).
pub const TEXT_LANG: &str = "text";
/// Pseudo-language of a file whose content is not loaded: binary, or text
/// too large to be worth holding (lockfiles, generated bundles).
pub const OPAQUE_LANG: &str = "opaque";

/// Intern a language name back to `&'static str`: every registry language
/// plus the pseudo-languages of skeleton nodes. Used when loading snapshots.
pub fn intern(name: &str) -> Option<&'static str> {
    match name {
        DIR_LANG => Some(DIR_LANG),
        TEXT_LANG => Some(TEXT_LANG),
        OPAQUE_LANG => Some(OPAQUE_LANG),
        _ => by_name(name).map(|l| l.name),
    }
}
