//! Shared data model for the index.
//!
//! Everything downstream (extract, resolve, graph, and eventually the write
//! layer) speaks in these types. Keep this module dependency-light.

use serde::{Deserialize, Serialize};

/// A symbol's stable identity. See `identity.rs` for how it is constructed.
///
/// It is a human-readable string on purpose: it is stable across body edits,
/// debuggable in logs, and usable directly as a map key without a side table.
pub type SymbolId = String;

/// The kind of thing a node represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SymbolKind {
    Function,
    Method,
    Class,
    Interface,
    Struct,
    Enum,
    Trait,
    Module,
    Constant,
    TypeAlias,
    /// A Rust `impl` block, named after the type it implements. Methods nest
    /// under it; method lookup is name-based so `struct:Foo` and every
    /// `impl:Foo` act as one type.
    Impl,
    /// A whole file. Currently unused as a node but reserved so the graph can
    /// carry file-level nodes when the write layer needs them.
    File,
    /// A C/C++ `union`. Not a container — unions don't nest methods.
    Union,
    /// A CSS rule, named after its first class/id selector.
    Rule,
}

impl SymbolKind {
    /// Containers can hold methods. Used to relabel a `Function` nested directly
    /// inside one of these as a `Method`.
    pub fn is_container(self) -> bool {
        matches!(
            self,
            SymbolKind::Class
                | SymbolKind::Interface
                | SymbolKind::Struct
                | SymbolKind::Trait
                | SymbolKind::Enum
                | SymbolKind::Impl
        )
    }

    /// Can a plain by-name call site ever target this kind? CSS rules and C
    /// unions can share a name with a function somewhere else in a totally
    /// unrelated language in the same repo (`.btn` the CSS rule vs. `btn()`
    /// the C function) — without this, resolution would treat the whole repo
    /// as one global namespace instead of one per language.
    pub fn is_callable(self) -> bool {
        !matches!(self, SymbolKind::Rule | SymbolKind::Union)
    }

    /// Short, stable tag used inside a `SymbolId`. Changing these strings
    /// changes every id, so treat them as a wire format.
    pub fn tag(self) -> &'static str {
        match self {
            SymbolKind::Function => "fn",
            SymbolKind::Method => "method",
            SymbolKind::Class => "class",
            SymbolKind::Interface => "iface",
            SymbolKind::Struct => "struct",
            SymbolKind::Enum => "enum",
            SymbolKind::Trait => "trait",
            SymbolKind::Module => "mod",
            SymbolKind::Constant => "const",
            SymbolKind::TypeAlias => "type",
            SymbolKind::Impl => "impl",
            SymbolKind::File => "file",
            SymbolKind::Union => "union",
            SymbolKind::Rule => "rule",
        }
    }

    /// Parse the suffix of a `def.<x>` tags-query capture into a kind.
    pub fn from_capture(s: &str) -> Option<SymbolKind> {
        Some(match s {
            "function" => SymbolKind::Function,
            "method" => SymbolKind::Method,
            "class" => SymbolKind::Class,
            "interface" => SymbolKind::Interface,
            "struct" => SymbolKind::Struct,
            "enum" => SymbolKind::Enum,
            "trait" => SymbolKind::Trait,
            "module" => SymbolKind::Module,
            "constant" => SymbolKind::Constant,
            "type" => SymbolKind::TypeAlias,
            "impl" => SymbolKind::Impl,
            "union" => SymbolKind::Union,
            "rule" => SymbolKind::Rule,
            _ => return None,
        })
    }
}

/// A location inside a file. Byte offsets drive text splicing (the write layer);
/// line numbers are for humans and agent-facing output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: u32,
    pub end_line: u32,
}

impl Span {
    /// Does this span strictly contain `byte`? Used for nesting and for finding
    /// the enclosing symbol of a call site.
    pub fn contains_byte(&self, byte: usize) -> bool {
        self.start_byte <= byte && byte < self.end_byte
    }
}

/// A code-bearing symbol node. This is the unit the AI reads and (later) writes.
///
/// Serialize-only: `lang` is a `&'static str` (interned from the registry), which
/// can't be deserialized into a `'static` borrow. When we add an on-disk store,
/// persistence will go through a small owned DTO rather than deserializing this
/// type directly.
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    /// Stable identity (see `identity.rs`).
    pub id: SymbolId,
    pub kind: SymbolKind,
    pub name: String,
    /// Repo-relative path, forward-slashed even on Windows.
    pub file: String,
    /// Where the symbol currently lives. Mutable across edits.
    pub span: Span,
    /// First line of the definition — cheap context without the full body.
    pub signature: String,
    /// The actual source text of this symbol. The "code inside the node."
    pub body: String,
    /// blake3 of `body`. Lets us answer "did this change?" without a diff.
    #[serde(with = "hex32")]
    pub content_hash: [u8; 32],
    pub lang: &'static str,
}

/// How two symbols relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EdgeKind {
    /// Structural parent → child (class contains method).
    Contains,
    /// Caller → callee.
    Calls,
    /// A non-call reference: an HTML page using a CSS rule, for example.
    Imports,
    /// Subclass → superclass.
    Extends,
    /// Implementor → interface/trait.
    Implements,
    /// Overriding method → the base-class method it shadows. Blast radius
    /// traverses these both ways: dynamic dispatch means changing either end
    /// can affect callers of the other.
    Overrides,
}

/// A directed relationship between two symbols. There is no confidence score:
/// an edge means the resolver is *certain* this is the target. Anything
/// ambiguous — a name matching several candidates with no signal to pick
/// between them — produces no edge at all rather than a guess. See
/// `resolve.rs` for the refusal rules that keep this true.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Edge {
    pub from: SymbolId,
    pub to: SymbolId,
    pub kind: EdgeKind,
}

/// Serde helper: store `[u8; 32]` hashes as hex strings in JSON.
mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(64);
        for b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        s.serialize_str(&out)
    }

    // Unused today (Node is serialize-only), kept so the `with` module is
    // complete for when an owned DTO round-trips hashes.
    #[allow(dead_code)]
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        let mut out = [0u8; 32];
        for (i, chunk) in s.as_bytes().chunks(2).enumerate().take(32) {
            let hi = (chunk[0] as char).to_digit(16).unwrap_or(0);
            let lo = chunk.get(1).map_or(0, |c| (*c as char).to_digit(16).unwrap_or(0));
            out[i] = ((hi << 4) | lo) as u8;
        }
        Ok(out)
    }
}
