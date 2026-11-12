//! On-disk snapshot of a built index, for warm starts.
//!
//! `Index::save` serializes everything derived (nodes, edges, per-file facts,
//! digests, stats) to `.sharingan/index.json` inside the repo. `Index::load`
//! restores it and the caller runs one `refresh()` — with the mtime fast-path
//! that's a stat sweep, not a re-parse. Cold start becomes warm start.
//!
//! The snapshot is a **cache**, never truth: any load problem (version bump,
//! unknown language, corrupt file) returns `None` and the caller rebuilds
//! from source. Deleting `.sharingan/` is always safe.

use serde::{Deserialize, Serialize};

use crate::extract::{Binding, Heritage, Import, RawRef, Reexport};
use crate::types::{Edge, Node, Span, SymbolKind};
use crate::lang;

/// Bump whenever the shape of anything below changes — OR the id scheme, or
/// resolution semantics: a warm-started stale graph would never self-heal
/// because unchanged files skip re-extraction. Stale caches rebuild.
pub const SNAPSHOT_VERSION: u32 = 4;

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub version: u32,
    pub digests: Vec<(String, [u8; 32])>,
    pub stats: Vec<(String, i128, u64)>,
    pub nodes: Vec<NodeDto>,
    pub edges: Vec<Edge>,
    pub refs: Vec<(String, Vec<RefDto>)>,
    pub imports: Vec<(String, Vec<ImportDto>)>,
    pub heritage: Vec<(String, Vec<HeritageDto>)>,
    pub bindings: Vec<(String, Vec<BindingDto>)>,
    pub reexports: Vec<(String, Vec<ReexportDto>)>,
    /// HTML only: class/id names referenced, keyed by file.
    pub style_refs: Vec<(String, Vec<String>)>,
}

/// `Node` with `lang` as an owned string (the live type interns `&'static str`).
#[derive(Serialize, Deserialize)]
pub struct NodeDto {
    pub id: String,
    pub kind: SymbolKind,
    pub name: String,
    pub file: String,
    pub span: Span,
    pub signature: String,
    pub body: String,
    pub content_hash: [u8; 32],
    pub lang: String,
}

impl NodeDto {
    pub fn from_node(n: &Node) -> NodeDto {
        NodeDto {
            id: n.id.clone(),
            kind: n.kind,
            name: n.name.clone(),
            file: n.file.clone(),
            span: n.span,
            signature: n.signature.clone(),
            body: n.body.clone(),
            content_hash: n.content_hash,
            lang: n.lang.to_string(),
        }
    }

    /// `None` if the language is no longer in the registry — caller rebuilds.
    pub fn into_node(self) -> Option<Node> {
        let lang = lang::by_name(&self.lang)?.name;
        Some(Node {
            id: self.id,
            kind: self.kind,
            name: self.name,
            file: self.file,
            span: self.span,
            signature: self.signature,
            body: self.body,
            content_hash: self.content_hash,
            lang,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct RefDto {
    pub name: String,
    pub site_byte: usize,
    pub file: String,
    pub lang: String,
    pub method: bool,
    pub receiver: Option<String>,
}

impl RefDto {
    pub fn from_ref(r: &RawRef) -> RefDto {
        RefDto {
            name: r.name.clone(),
            site_byte: r.site_byte,
            file: r.file.clone(),
            lang: r.lang.to_string(),
            method: r.method,
            receiver: r.receiver.clone(),
        }
    }

    pub fn into_ref(self) -> Option<RawRef> {
        let lang = lang::by_name(&self.lang)?.name;
        Some(RawRef {
            name: self.name,
            site_byte: self.site_byte,
            file: self.file,
            lang,
            method: self.method,
            receiver: self.receiver,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct ImportDto {
    pub name: String,
    pub target: String,
    pub module: Option<String>,
}

impl ImportDto {
    pub fn from_import(i: &Import) -> ImportDto {
        ImportDto { name: i.name.clone(), target: i.target.clone(), module: i.module.clone() }
    }
    pub fn into_import(self) -> Import {
        Import { name: self.name, target: self.target, module: self.module }
    }
}

#[derive(Serialize, Deserialize)]
pub struct HeritageDto {
    pub subject: String,
    pub base: String,
    pub implements: bool,
}

impl HeritageDto {
    pub fn from_heritage(h: &Heritage) -> HeritageDto {
        HeritageDto { subject: h.subject.clone(), base: h.base.clone(), implements: h.implements }
    }
    pub fn into_heritage(self) -> Heritage {
        Heritage { subject: self.subject, base: self.base, implements: self.implements }
    }
}

#[derive(Serialize, Deserialize)]
pub struct BindingDto {
    pub var: String,
    pub ctor: String,
    pub site_byte: usize,
}

impl BindingDto {
    pub fn from_binding(b: &Binding) -> BindingDto {
        BindingDto { var: b.var.clone(), ctor: b.ctor.clone(), site_byte: b.site_byte }
    }
    pub fn into_binding(self) -> Binding {
        Binding { var: self.var, ctor: self.ctor, site_byte: self.site_byte }
    }
}

#[derive(Serialize, Deserialize)]
pub struct ReexportDto {
    pub name: Option<String>,
    pub module: String,
}

impl ReexportDto {
    pub fn from_reexport(r: &Reexport) -> ReexportDto {
        ReexportDto { name: r.name.clone(), module: r.module.clone() }
    }
    pub fn into_reexport(self) -> Reexport {
        Reexport { name: self.name, module: self.module }
    }
}
