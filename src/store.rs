//! On-disk snapshot of a built index, for warm starts.
//!
//! `Index::save` serializes nodes, edges, per-file facts, digests, and stats to
//! `.sharingan/index.json` inside the repo. `Index::load` restores it; the
//! caller then runs `refresh()`, which skips files whose mtime and size are
//! unchanged. The snapshot is a cache: any load problem (version mismatch,
//! unknown language, corrupt file) returns `None` and the caller rebuilds from
//! source. Deleting `.sharingan/` is safe.

use serde::{Deserialize, Serialize};

use crate::extract::{Binding, Heritage, Import, RawRef, Reexport};
use crate::types::{Edge, Node, Span, SymbolKind};
use crate::lang;

/// Snapshot format version. Must be bumped when any type below, the id scheme,
/// or resolution semantics change: unchanged files are not re-extracted on
/// load, so a stale snapshot would otherwise persist. Mismatched versions rebuild.
pub const SNAPSHOT_VERSION: u32 = 13;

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
    pub decl_byte: usize,
    pub ret_type: String,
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
            decl_byte: n.decl_byte,
            ret_type: n.ret_type.clone(),
            content_hash: n.content_hash,
            lang: n.lang.to_string(),
        }
    }

    /// `None` if the language is no longer in the registry — caller rebuilds.
    pub fn into_node(self) -> Option<Node> {
        let lang = lang::intern(&self.lang)?;
        Some(Node {
            id: self.id,
            kind: self.kind,
            name: self.name,
            file: self.file,
            span: self.span,
            signature: self.signature,
            body: self.body,
            decl_byte: self.decl_byte,
            ret_type: self.ret_type,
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
    pub name_byte: usize,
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
            name_byte: r.name_byte,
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
            name_byte: self.name_byte,
        })
    }
}

#[derive(Serialize, Deserialize)]
pub struct ImportDto {
    pub name: String,
    pub target: String,
    pub module: Option<String>,
    pub site_byte: usize,
    pub name_byte: Option<usize>,
    pub whole_module: bool,
}

impl ImportDto {
    pub fn from_import(i: &Import) -> ImportDto {
        ImportDto {
            name: i.name.clone(),
            target: i.target.clone(),
            module: i.module.clone(),
            site_byte: i.site_byte,
            name_byte: i.name_byte,
            whole_module: i.whole_module,
        }
    }
    pub fn into_import(self) -> Import {
        Import { name: self.name, target: self.target, module: self.module, site_byte: self.site_byte, name_byte: self.name_byte, whole_module: self.whole_module }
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
    pub block_start: usize,
    pub block_end: usize,
}

impl BindingDto {
    pub fn from_binding(b: &Binding) -> BindingDto {
        BindingDto {
            var: b.var.clone(),
            ctor: b.ctor.clone(),
            site_byte: b.site_byte,
            block_start: b.block_start,
            block_end: b.block_end,
        }
    }
    pub fn into_binding(self) -> Binding {
        Binding {
            var: self.var,
            ctor: self.ctor,
            site_byte: self.site_byte,
            block_start: self.block_start,
            block_end: self.block_end,
        }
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
