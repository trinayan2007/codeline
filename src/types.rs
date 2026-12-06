//! Shared data model for the index: symbol kinds, nodes, spans, and edges.

use serde::{Deserialize, Serialize};

/// A symbol's stable identity, a human-readable structural path. See
/// `identity.rs` for the format.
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
    /// A whole file, containing its top-level regions. A parsed file's text
    /// lives in its children; a file no grammar parses (`.yaml`, `.md`, `.sql`,
    /// …) carries its whole text in this node.
    File,
    /// A directory. Contains directories and files.
    Dir,
    /// The top of a parsed file: imports, package/module declarations,
    /// `#include`s, module docstrings, leading comments. One per file at most.
    Heading,
    /// Top-level code that belongs to no symbol: constants, globals, the
    /// `if __name__ == "__main__":` guard, setup calls, free-floating comment
    /// banners. Named after the region it follows, so its id is stable as
    /// long as its neighbour is.
    Loose,
    /// A C or Rust `union`. Not a container.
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

    /// Whether a by-name call site can target this kind. Excludes CSS rules,
    /// unions, constants, skeleton nodes, and regions, so a call `btn()` never
    /// resolves to a CSS rule `.btn`.
    pub fn is_callable(self) -> bool {
        !matches!(
            self,
            SymbolKind::Rule
                | SymbolKind::Union
                | SymbolKind::Constant
                | SymbolKind::File
                | SymbolKind::Dir
                | SymbolKind::Heading
                | SymbolKind::Loose
        )
    }

    /// Skeleton nodes: the file system itself (dirs and files), as opposed to
    /// code regions inside a file.
    pub fn is_skeleton(self) -> bool {
        matches!(self, SymbolKind::File | SymbolKind::Dir)
    }

    /// Regions of a file that are not named definitions: the heading and
    /// loose top-level code. They can be read and edited, never renamed.
    pub fn is_region(self) -> bool {
        matches!(self, SymbolKind::Heading | SymbolKind::Loose)
    }

    /// A named definition (function, class, rule, …): the kinds a rename
    /// applies to.
    pub fn is_symbol(self) -> bool {
        !self.is_skeleton() && !self.is_region()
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
            SymbolKind::Dir => "dir",
            SymbolKind::Heading => "heading",
            SymbolKind::Loose => "loose",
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

/// A location inside a file. Byte offsets are used for text splicing; line
/// numbers are 1-based display positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: u32,
    pub end_line: u32,
}

impl Span {
    /// Whether `byte` lies in `[start_byte, end_byte)`.
    pub fn contains_byte(&self, byte: usize) -> bool {
        self.start_byte <= byte && byte < self.end_byte
    }
}

/// A graph node: a symbol, region, file, or directory, with its source text.
///
/// Serialize-only: `lang` is an interned `&'static str` and cannot be
/// deserialized. Snapshots go through `store::NodeDto`.
#[derive(Debug, Clone, Serialize)]
pub struct Node {
    /// Stable identity (see `identity.rs`).
    pub id: SymbolId,
    pub kind: SymbolKind,
    pub name: String,
    /// Repo-relative path, forward-slashed even on Windows.
    pub file: String,
    /// Current location in the file.
    pub span: Span,
    /// First line of the definition.
    pub signature: String,
    /// Source text of the node.
    pub body: String,
    /// Where the declaration proper starts. `span` begins earlier when the
    /// definition carries attachments (decorators, doc comments, `export`,
    /// `#[derive]`); this points past them, at the line that names it.
    pub decl_byte: usize,
    /// For functions and methods: the declared return type, reduced to one
    /// type name (`-> Optional[User]` → `User`, `Result<Graph>` → `Graph`,
    /// `Self` kept as-is). Empty when undeclared or not a plain type. Used to
    /// type variables assigned from a call.
    pub ret_type: String,
    /// blake3 hash of `body`.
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
    /// Overriding method → the base-class method it overrides. Impact analysis
    /// traverses these in both directions.
    Overrides,
}

/// A directed relationship between two symbols. The resolver emits an edge only
/// when the target is unambiguous; ambiguous references produce no edge (see
/// `resolve.rs`).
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

    // Required by `#[serde(with)]` for completeness; `Node` is serialize-only.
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
