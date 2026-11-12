//! The orchestrator: walk → hash → parse → extract → resolve (heritage,
//! overrides, calls) → graph, as `Index::build` (full), `Index::update`
//! (incremental), and `Index::load`/`save` (warm starts).
//!
//! Files are parsed and extracted in parallel with `rayon`; results merge
//! single-threaded (cheap, keeps the graph lock-free).
//!
//! ## The incremental invariant
//!
//! `update()` must produce the byte-identical graph a full rebuild would.
//! A CALLS edge from file B can only change if:
//!   (a) B itself changed (its calls, imports, bindings, or symbols moved),
//!   (b) the candidate set for a name B calls changed — every such name is in
//!       `affected_names` (old symbols of touched files + their new symbols),
//!   (c) B contains a type whose inheritance *chain* passes through a touched
//!       file — `self.x()` may now resolve to a different ancestor,
//!   (d) B's imports resolve **through** a touched file (re-export chains) —
//!       covered because barrel files define names via imports/reexports whose
//!       targets are in `affected_names` when their sources change, and
//!       because touched barrels themselves make importers dirty via (b) when
//!       any of their forwarded names are affected.
//! Heritage and override edges are few, so they are recomputed globally
//! (still cheap); CALLS stay targeted.
//!
//! ## Freshness cost
//!
//! `refresh()` uses an mtime+size fast-path: unchanged files are stat-compared,
//! not re-read or re-hashed. A no-op refresh over a big tree is a directory
//! walk plus stats — milliseconds — which is what makes read-repair-on-every-
//! tool-call affordable.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use anyhow::Result;
use rayon::prelude::*;

use crate::extract::{self, Binding, FileArtifacts, Heritage, Import, RawRef, Reexport};
use crate::graph::Graph;
use crate::hashing::{self, FileDigests};
use crate::identity;
use crate::resolve::{self, ClassBases, Facts, SymbolTable};
use crate::store::{self, Snapshot};
use crate::types::{Edge, EdgeKind};
use crate::{lang, walk};

/// A built index: the graph, per-file digests + stat data (for incremental
/// diff), and per-file facts so updates re-resolve without re-parsing
/// untouched files.
pub struct Index {
    pub graph: Graph,
    pub digests: FileDigests,
    /// file → (mtime_ns, size): the fast-path for skipping unchanged files.
    file_stats: HashMap<String, (i128, u64)>,
    file_refs: HashMap<String, Vec<RawRef>>,
    file_imports: HashMap<String, Vec<Import>>,
    file_heritage: HashMap<String, Vec<Heritage>>,
    file_bindings: HashMap<String, Vec<Binding>>,
    file_reexports: HashMap<String, Vec<Reexport>>,
    /// HTML only: class/id names referenced, resolved against CSS rules.
    file_style_refs: HashMap<String, Vec<String>>,
}

impl Index {
    fn empty() -> Index {
        Index {
            graph: Graph::new(),
            digests: FileDigests::new(),
            file_stats: HashMap::new(),
            file_refs: HashMap::new(),
            file_imports: HashMap::new(),
            file_heritage: HashMap::new(),
            file_bindings: HashMap::new(),
            file_reexports: HashMap::new(),
            file_style_refs: HashMap::new(),
        }
    }

    fn facts(&self) -> Facts<'_> {
        Facts {
            imports: &self.file_imports,
            bindings: &self.file_bindings,
            reexports: &self.file_reexports,
            heritage: &self.file_heritage,
        }
    }

    /// Full index of `root`.
    pub fn build(root: &Path) -> Result<Index> {
        let files = walk::walk(root);

        let per_file: Vec<(String, [u8; 32], (i128, u64), FileArtifacts)> = files
            .par_iter()
            .filter_map(|d| {
                let bytes = fs::read(&d.abs_path).ok()?;
                let language = lang::detect(&d.abs_path)?;
                // Hash raw bytes so change-detection matches `refresh` (a file
                // with invalid UTF-8 must not look "changed" on every pass).
                let hash = hashing::hash_bytes(&bytes);
                let source = String::from_utf8_lossy(&bytes);
                let artifacts = extract::extract(&d.rel_path, language, &source);
                Some((d.rel_path.clone(), hash, (d.mtime_ns, d.size), artifacts))
            })
            .collect();

        let mut index = Index::empty();
        for (rel, hash, stat, art) in per_file {
            index.digests.insert(rel.clone(), hash);
            index.file_stats.insert(rel.clone(), stat);
            index.absorb_artifacts(rel, art);
        }

        // Resolve everything once all symbols exist: heritage first (calls
        // walk the inheritance chain), then overrides, then all calls.
        let mut all_refs: Vec<RawRef> = index.file_refs.values().flatten().cloned().collect();
        sort_refs(&mut all_refs);
        let new_edges = {
            let table = SymbolTable::new(&index.graph);
            let facts = index.facts();
            let (mut edges, bases) = resolve::resolve_heritage(&table, &facts);
            edges.extend(resolve::compute_overrides(&table, &bases));
            edges.extend(resolve::resolve_calls(&table, &all_refs, &facts, &bases));
            edges.extend(resolve::resolve_style_refs(
                &table,
                &index.file_style_refs,
                index.file_style_refs.keys().cloned(),
            ));
            edges
        };
        for e in new_edges {
            index.graph.add_edge(e);
        }
        index.graph.reindex();

        Ok(index)
    }

    /// Incrementally fold changed/deleted files into the index. Paths are
    /// repo-relative and forward-slashed, as produced by `FileDigests::diff`.
    pub fn update(&mut self, root: &Path, changed: &[String], deleted: &[String]) -> Result<()> {
        // Old inheritance structure, captured before anything is removed —
        // chain-dirty detection below needs both the old and new shape.
        let old_bases: ClassBases = {
            let mut m: ClassBases = HashMap::new();
            for e in self.graph.edges() {
                if matches!(e.kind, EdgeKind::Extends | EdgeKind::Implements) {
                    m.entry(e.from.clone()).or_default().push(e.to.clone());
                }
            }
            m
        };

        let touched: HashSet<String> = changed.iter().chain(deleted.iter()).cloned().collect();
        let mut affected_names: HashSet<String> = self
            .graph
            .nodes()
            .filter(|n| touched.contains(n.file.as_str()))
            .map(|n| n.name.clone())
            .collect();
        // Names forwarded by touched barrel files count as affected too: an
        // importer through the barrel must re-resolve.
        for f in &touched {
            for i in self.file_imports.get(f).into_iter().flatten() {
                affected_names.insert(i.name.clone());
            }
            for r in self.file_reexports.get(f).into_iter().flatten() {
                if let Some(n) = &r.name {
                    affected_names.insert(n.clone());
                }
            }
        }

        for f in deleted {
            self.graph.remove_file(f);
            self.digests.remove(f);
            self.file_stats.remove(f);
            self.remove_facts(f);
        }

        for f in changed {
            self.graph.remove_file(f);
            let abs = root.join(f);
            let bytes = match fs::read(&abs) {
                Ok(b) => b,
                Err(_) => {
                    // Raced with a delete; treat as gone.
                    self.digests.remove(f);
                    self.file_stats.remove(f);
                    self.remove_facts(f);
                    continue;
                }
            };
            let Some(language) = lang::detect(&abs) else { continue };
            let hash = hashing::hash_bytes(&bytes);
            let source = String::from_utf8_lossy(&bytes);
            let art = extract::extract(f, language, &source);

            for node in &art.nodes {
                affected_names.insert(node.name.clone());
            }
            for i in &art.imports {
                affected_names.insert(i.name.clone());
            }
            for r in &art.reexports {
                if let Some(n) = &r.name {
                    affected_names.insert(n.clone());
                }
            }
            self.digests.insert(f.clone(), hash);
            self.file_stats.insert(f.clone(), stat_of(&abs));
            self.absorb_artifacts(f.clone(), art);
        }

        // --- Resolution (read-only against the settled node set). ---
        let (new_edges, dirty) = {
            let table = SymbolTable::new(&self.graph);
            let facts = self.facts();

            // Heritage + overrides: recomputed globally (few and cheap).
            let (mut edges, bases) = resolve::resolve_heritage(&table, &facts);
            edges.extend(resolve::compute_overrides(&table, &bases));

            // Dirty files: touched ∪ callers of affected names ∪ files whose
            // types' inheritance chain (old or new) passes through a touched
            // file. BTreeSet for deterministic re-resolution order.
            let mut dirty: BTreeSet<String> = touched.iter().cloned().collect();
            for (file, refs) in &self.file_refs {
                if refs.iter().any(|r| affected_names.contains(&r.name)) {
                    dirty.insert(file.clone());
                }
            }
            // HTML pages whose class/id references name something that just
            // changed (a CSS rule renamed, added, or removed) need their
            // style-ref edges re-linked the same way a caller re-resolves.
            for (file, style_refs) in &self.file_style_refs {
                if style_refs.iter().any(|n| affected_names.contains(n)) {
                    dirty.insert(file.clone());
                }
            }
            for node in self.graph.nodes().filter(|n| n.kind.is_container()) {
                if chain_touches(&node.id, &old_bases, &bases, &touched) {
                    dirty.insert(node.file.clone());
                }
            }

            let mut refs: Vec<RawRef> = dirty
                .iter()
                .filter_map(|f| self.file_refs.get(f))
                .flatten()
                .cloned()
                .collect();
            sort_refs(&mut refs);
            edges.extend(resolve::resolve_calls(&table, &refs, &facts, &bases));
            edges.extend(resolve::resolve_style_refs(
                &table,
                &self.file_style_refs,
                dirty.iter().cloned(),
            ));
            (edges, dirty)
        };

        // --- Mutation: drop superseded edges, install the fresh ones. ---
        self.graph.retain_edges(|e| match e.kind {
            EdgeKind::Extends | EdgeKind::Implements | EdgeKind::Overrides => false,
            EdgeKind::Calls | EdgeKind::Imports => {
                identity::file_of(&e.from).map_or(true, |f| !dirty.contains(f))
            }
            _ => true,
        });
        for e in new_edges {
            self.graph.add_edge(e);
        }
        self.graph.reindex();

        Ok(())
    }

    /// Re-derive the change set from disk and apply it. The mtime+size
    /// fast-path means unchanged files cost one stat, not a read+hash.
    /// Returns `(changed, deleted)` counts.
    pub fn refresh(&mut self, root: &Path) -> Result<(usize, usize)> {
        let files = walk::walk(root);
        let mut fresh = FileDigests::new();
        let mut fresh_stats: HashMap<String, (i128, u64)> = HashMap::new();

        for d in &files {
            fresh_stats.insert(d.rel_path.clone(), (d.mtime_ns, d.size));
            let known = self.file_stats.get(&d.rel_path) == Some(&(d.mtime_ns, d.size))
                && d.mtime_ns != 0;
            let digest = if known {
                match self.digests.get(&d.rel_path) {
                    Some(h) => *h,
                    None => match fs::read(&d.abs_path) {
                        Ok(b) => hashing::hash_bytes(&b),
                        Err(_) => continue,
                    },
                }
            } else {
                match fs::read(&d.abs_path) {
                    Ok(b) => hashing::hash_bytes(&b),
                    Err(_) => continue,
                }
            };
            fresh.insert(d.rel_path.clone(), digest);
        }

        let (changed, deleted) = self.digests.diff(&fresh);
        let counts = (changed.len(), deleted.len());
        // Install fresh stats first; update() re-stats the files it re-reads.
        self.file_stats = fresh_stats;
        self.update(root, &changed, &deleted)?;
        Ok(counts)
    }

    // -- persistence ---------------------------------------------------------

    /// Where the snapshot lives, relative to the indexed root.
    fn snapshot_path(root: &Path) -> std::path::PathBuf {
        root.join(".sharingan").join("index.json")
    }

    /// Serialize the whole index. Failures are the caller's to log — the
    /// snapshot is a cache, losing it costs one rebuild.
    pub fn save(&self, root: &Path) -> Result<()> {
        let snap = Snapshot {
            version: store::SNAPSHOT_VERSION,
            digests: self.digests.entries(),
            stats: self
                .file_stats
                .iter()
                .map(|(f, (m, s))| (f.clone(), *m, *s))
                .collect(),
            nodes: self.graph.nodes().map(store::NodeDto::from_node).collect(),
            edges: self.graph.edges().cloned().collect(),
            refs: self
                .file_refs
                .iter()
                .map(|(f, v)| (f.clone(), v.iter().map(store::RefDto::from_ref).collect()))
                .collect(),
            imports: self
                .file_imports
                .iter()
                .map(|(f, v)| (f.clone(), v.iter().map(store::ImportDto::from_import).collect()))
                .collect(),
            heritage: self
                .file_heritage
                .iter()
                .map(|(f, v)| {
                    (f.clone(), v.iter().map(store::HeritageDto::from_heritage).collect())
                })
                .collect(),
            bindings: self
                .file_bindings
                .iter()
                .map(|(f, v)| {
                    (f.clone(), v.iter().map(store::BindingDto::from_binding).collect())
                })
                .collect(),
            reexports: self
                .file_reexports
                .iter()
                .map(|(f, v)| {
                    (f.clone(), v.iter().map(store::ReexportDto::from_reexport).collect())
                })
                .collect(),
            style_refs: self
                .file_style_refs
                .iter()
                .map(|(f, v)| (f.clone(), v.clone()))
                .collect(),
        };
        let path = Self::snapshot_path(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec(&snap)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Restore from the snapshot. `None` on any problem — caller rebuilds.
    /// Always follow with `refresh()` to reconcile disk drift.
    pub fn load(root: &Path) -> Option<Index> {
        let bytes = fs::read(Self::snapshot_path(root)).ok()?;
        let snap: Snapshot = serde_json::from_slice(&bytes).ok()?;
        if snap.version != store::SNAPSHOT_VERSION {
            return None;
        }

        let mut index = Index::empty();
        for (f, h) in snap.digests {
            index.digests.insert(f, h);
        }
        for (f, m, s) in snap.stats {
            index.file_stats.insert(f, (m, s));
        }
        for dto in snap.nodes {
            index.graph.add_node(dto.into_node()?);
        }
        for e in snap.edges {
            index.graph.add_edge(e);
        }
        for (f, v) in snap.refs {
            let refs: Option<Vec<RawRef>> = v.into_iter().map(store::RefDto::into_ref).collect();
            index.file_refs.insert(f, refs?);
        }
        for (f, v) in snap.imports {
            index
                .file_imports
                .insert(f, v.into_iter().map(store::ImportDto::into_import).collect());
        }
        for (f, v) in snap.heritage {
            index
                .file_heritage
                .insert(f, v.into_iter().map(store::HeritageDto::into_heritage).collect());
        }
        for (f, v) in snap.bindings {
            index
                .file_bindings
                .insert(f, v.into_iter().map(store::BindingDto::into_binding).collect());
        }
        for (f, v) in snap.reexports {
            index
                .file_reexports
                .insert(f, v.into_iter().map(store::ReexportDto::into_reexport).collect());
        }
        for (f, v) in snap.style_refs {
            index.file_style_refs.insert(f, v);
        }
        index.graph.reindex();
        Some(index)
    }

    // -- write-layer lookups ---------------------------------------------------

    /// Every call site that resolves to `target`, as `(file, site_byte,
    /// confidence)`. The write layer's rename uses this to rewrite exactly the
    /// right identifiers — and to report the low-confidence ones it skipped.
    pub fn call_sites_of(&self, target: &str) -> Vec<(String, usize, f32)> {
        let Some(node) = self.graph.node(target) else { return Vec::new() };
        let name = node.name.clone();
        let table = SymbolTable::new(&self.graph);
        let facts = self.facts();
        let (_, bases) = resolve::resolve_heritage(&table, &facts);
        let mut out = Vec::new();
        let mut files: Vec<&String> = self.file_refs.keys().collect();
        files.sort();
        for file in files {
            for r in self.file_refs[file.as_str()].iter().filter(|r| r.name == name) {
                if let Some((_, to, conf)) = resolve::resolve_ref(&table, r, &facts, &bases) {
                    if to == *target {
                        out.push((file.clone(), r.site_byte, conf));
                    }
                }
            }
        }
        out
    }

    /// Files whose import facts bind `name` — rename rewrites their import
    /// statements too.
    pub fn files_importing(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self
            .file_imports
            .iter()
            .filter(|(_, imps)| imps.iter().any(|i| i.name == name || i.target == name))
            .map(|(f, _)| f.clone())
            .collect();
        out.sort();
        out
    }

    /// Merge one file's extraction output into the graph and side tables.
    fn absorb_artifacts(&mut self, rel: String, art: FileArtifacts) {
        for node in art.nodes {
            self.graph.add_node(node);
        }
        for (parent, child) in art.contains {
            self.graph.add_edge(Edge {
                from: parent,
                to: child,
                kind: EdgeKind::Contains,
                confidence: 1.0,
            });
        }
        self.file_refs.insert(rel.clone(), art.refs);
        self.file_imports.insert(rel.clone(), art.imports);
        self.file_heritage.insert(rel.clone(), art.heritage);
        self.file_bindings.insert(rel.clone(), art.bindings);
        self.file_reexports.insert(rel.clone(), art.reexports);
        self.file_style_refs.insert(rel, art.style_refs);
    }

    fn remove_facts(&mut self, file: &str) {
        self.file_refs.remove(file);
        self.file_imports.remove(file);
        self.file_heritage.remove(file);
        self.file_bindings.remove(file);
        self.file_reexports.remove(file);
        self.file_style_refs.remove(file);
    }
}

fn stat_of(path: &Path) -> (i128, u64) {
    match fs::metadata(path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i128)
                .unwrap_or(0);
            (mtime, meta.len())
        }
        Err(_) => (0, 0),
    }
}

/// Does this type's inheritance chain — under the old *or* new structure —
/// pass through any touched file? Depth-capped against cycles in broken code.
fn chain_touches(
    class_id: &str,
    old_bases: &ClassBases,
    new_bases: &ClassBases,
    touched: &HashSet<String>,
) -> bool {
    let mut frontier: Vec<&str> = vec![class_id];
    let mut seen: HashSet<&str> = HashSet::new();
    for _ in 0..8 {
        let mut next: Vec<&str> = Vec::new();
        for cid in frontier {
            if !seen.insert(cid) {
                continue;
            }
            if let Some(f) = identity::file_of(cid) {
                if touched.contains(f) {
                    return true;
                }
            }
            for m in [old_bases, new_bases] {
                if let Some(bs) = m.get(cid) {
                    next.extend(bs.iter().map(String::as_str));
                }
            }
        }
        if next.is_empty() {
            return false;
        }
        frontier = next;
    }
    false
}

/// Stable resolution order: HashMap iteration is random, and edge vector order
/// feeds query output order — sort so identical inputs give identical graphs.
fn sort_refs(refs: &mut [RawRef]) {
    refs.sort_by(|a, b| a.file.cmp(&b.file).then(a.site_byte.cmp(&b.site_byte)));
}
