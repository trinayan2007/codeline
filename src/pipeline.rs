//! Index construction: walk, hash, parse, extract, resolve (heritage,
//! overrides, calls, imports, style refs), and build the graph. Exposed as
//! `Index::build` (full), `Index::update` / `Index::refresh` (incremental),
//! and `Index::load` / `Index::save` (snapshot persistence).
//!
//! Files are parsed and extracted in parallel with `rayon`; results are
//! merged into the graph on one thread.
//!
//! ## Incremental invariant
//!
//! `update()` must produce the same graph a full rebuild would. A CALLS edge
//! from file B can only change if:
//!   (a) B itself changed (its calls, imports, bindings, or symbols),
//!   (b) the candidate set for a name B calls changed; every such name is in
//!       `affected_names` (old and new symbols of touched files),
//!   (c) B contains a type whose inheritance chain passes through a touched
//!       file, so `self.x()` may resolve to a different ancestor,
//!   (d) B's imports resolve through a touched file (re-export chains);
//!       names imported or re-exported by touched files are added to
//!       `affected_names`, which makes their importers dirty via (b),
//!   (e) a receiver type in B depends on a field binding or declared return
//!       type in a touched file: B's receivers name a field a touched file
//!       binds (`s.repo` when `self.repo = …` changed), or B's bindings name
//!       an affected function or type, directly or through a chain of
//!       declared return types,
//!   (f) the set of Python source roots changed (a package was added or
//!       removed): every file with Python imports is re-resolved.
//! Heritage and override edges are recomputed globally; CALLS edges only for
//! dirty files. IMPORTS edges are re-resolved for the same dirty set, plus
//! every file whose import module path could match a touched file.
//!
//! ## Skeleton
//!
//! Every walked file becomes a File node: parsed files contain their
//! heading, symbols, and loose code; other files carry their text, or
//! nothing for binary and oversized files. Dir nodes and dir -> child
//! CONTAINS edges are rebuilt from the file set after every build and update
//! (`rebuild_skeleton`).
//!
//! ## Refresh
//!
//! `refresh()` skips files whose mtime and size match the stored values, so
//! unchanged files are stat'ed rather than re-read and re-hashed.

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
use crate::types::{Edge, EdgeKind, Node, Span, SymbolKind};
use crate::{lang, walk};

/// A built index: the graph, per-file digests and stat data for change
/// detection, and per-file extraction facts so updates re-resolve without
/// re-parsing untouched files.
pub struct Index {
    pub graph: Graph,
    pub digests: FileDigests,
    /// file -> (mtime_ns, size), used to skip unchanged files on refresh.
    file_stats: HashMap<String, (i128, u64)>,
    file_refs: HashMap<String, Vec<RawRef>>,
    file_imports: HashMap<String, Vec<Import>>,
    file_heritage: HashMap<String, Vec<Heritage>>,
    file_bindings: HashMap<String, Vec<Binding>>,
    file_reexports: HashMap<String, Vec<Reexport>>,
    /// HTML only: referenced class/id names, resolved against CSS rules.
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

    /// Builds a full index of `root`.
    pub fn build(root: &Path) -> Result<Index> {
        let files = walk::walk(root);

        let per_file: Vec<(String, [u8; 32], (i128, u64), FileArtifacts)> = files
            .par_iter()
            .filter_map(|d| {
                let (hash, artifacts) = load_file(&d.abs_path, &d.rel_path, d.size, d.mtime_ns)?;
                Some((d.rel_path.clone(), hash, (d.mtime_ns, d.size), artifacts))
            })
            .collect();

        let mut index = Index::empty();
        for (rel, hash, stat, art) in per_file {
            index.digests.insert(rel.clone(), hash);
            index.file_stats.insert(rel.clone(), stat);
            index.absorb_artifacts(rel, art);
        }
        index.rebuild_skeleton();

        // Resolve after all symbols exist: heritage first (call resolution
        // walks the inheritance chain), then overrides, calls, style refs, imports.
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
            edges.extend(resolve::resolve_imports(&table, &facts, index.file_imports.keys().cloned()));
            edges
        };
        for e in new_edges {
            index.graph.add_edge(e);
        }
        index.graph.reindex();

        Ok(index)
    }

    /// Applies changed and deleted files to the index. Paths are
    /// repo-relative and forward-slashed, as produced by `FileDigests::diff`.
    pub fn update(&mut self, root: &Path, changed: &[String], deleted: &[String]) -> Result<()> {
        // Old inheritance structure, captured before anything is removed;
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
        // Names imported or re-exported by touched files are affected too, so
        // files importing through them re-resolve.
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

        // Fields bound by touched files, before and after the change.
        let mut touched_fields: HashSet<String> = HashSet::new();
        for f in &touched {
            for b in self.file_bindings.get(f).into_iter().flatten() {
                if let Some(field) = field_name(&b.var) {
                    touched_fields.insert(field.to_string());
                }
            }
        }
        let old_py_roots = self.python_roots();

        for f in deleted {
            self.graph.remove_file(f);
            self.digests.remove(f);
            self.file_stats.remove(f);
            self.remove_facts(f);
        }

        for f in changed {
            self.graph.remove_file(f);
            let abs = root.join(f);
            let (mtime, size) = stat_of(&abs);
            let Some((hash, art)) = load_file(&abs, f, size, mtime) else {
                // File was deleted after the diff; treat it as gone.
                self.digests.remove(f);
                self.file_stats.remove(f);
                self.remove_facts(f);
                continue;
            };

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
            for b in &art.bindings {
                if let Some(field) = field_name(&b.var) {
                    touched_fields.insert(field.to_string());
                }
            }
            self.digests.insert(f.clone(), hash);
            self.file_stats.insert(f.clone(), (mtime, size));
            self.absorb_artifacts(f.clone(), art);
        }
        self.rebuild_skeleton();
        let roots_changed = old_py_roots != self.python_roots();

        // Resolution (read-only against the settled node set).
        let (new_edges, dirty) = {
            let table = SymbolTable::new(&self.graph);
            let facts = self.facts();

            // Heritage and overrides are recomputed globally.
            let (mut edges, bases) = resolve::resolve_heritage(&table, &facts);
            edges.extend(resolve::compute_overrides(&table, &bases));

            // Dirty files: touched, callers of affected names, HTML pages
            // referencing affected names, files whose types' inheritance chain
            // (old or new) passes through a touched file, and affected
            // importers. BTreeSet gives a deterministic re-resolution order.
            let mut dirty: BTreeSet<String> = touched.iter().cloned().collect();
            for (file, refs) in &self.file_refs {
                if refs.iter().any(|r| affected_names.contains(&r.name)) {
                    dirty.insert(file.clone());
                }
            }
            // Receiver types that may depend on a touched file (see (e)).
            let (type_names, fields) = self.type_dependencies(&affected_names, touched_fields);
            for (file, refs) in &self.file_refs {
                let uses_field = refs.iter().any(|r| {
                    r.receiver.as_deref().map_or(false, |recv| {
                        recv.split('.').skip(1).any(|seg| fields.contains(seg))
                    })
                });
                if uses_field {
                    dirty.insert(file.clone());
                }
            }
            for (file, bindings) in &self.file_bindings {
                if bindings.iter().any(|b| binding_names(b).any(|n| type_names.contains(n))) {
                    dirty.insert(file.clone());
                }
            }
            if roots_changed {
                for file in self.file_imports.keys() {
                    if lang::detect(Path::new(file)).map_or(false, |l| l.name == "python") {
                        dirty.insert(file.clone());
                    }
                }
            }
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
            // Importers whose import edges may have changed: they import an
            // affected name, or their module path could match a touched file
            // (added, deleted, or in a package directory).
            for (file, imports) in &self.file_imports {
                if dirty.contains(file) {
                    continue;
                }
                let lang = lang::detect(Path::new(file)).map_or("", |l| l.name);
                let hit = imports.iter().any(|i| {
                    affected_names.contains(&i.name)
                        || affected_names.contains(&i.target)
                        || i.module.as_deref().map_or(false, |m| {
                            touched.iter().any(|t| resolve::module_may_match(m, file, lang, t))
                        })
                });
                if hit {
                    dirty.insert(file.clone());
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
            edges.extend(resolve::resolve_imports(&table, &facts, dirty.iter().cloned()));
            (edges, dirty)
        };

        // Drop superseded edges and install the new ones.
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

    /// Re-derives the change set from disk and applies it. Files whose mtime
    /// and size are unchanged are not re-read. Returns `(changed, deleted)` counts.
    pub fn refresh(&mut self, root: &Path) -> Result<(usize, usize)> {
        let files = walk::walk(root);
        let mut fresh = FileDigests::new();
        let mut fresh_stats: HashMap<String, (i128, u64)> = HashMap::new();

        for d in &files {
            fresh_stats.insert(d.rel_path.clone(), (d.mtime_ns, d.size));
            let known = self.file_stats.get(&d.rel_path) == Some(&(d.mtime_ns, d.size))
                && d.mtime_ns != 0;
            let cached = if known { self.digests.get(&d.rel_path).copied() } else { None };
            let digest = match cached {
                Some(h) => h,
                None => match digest_of(&d.abs_path, d.size, d.mtime_ns) {
                    Some(h) => h,
                    None => continue,
                },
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

    /// Snapshot path: `<root>/.codeline/index.json`.
    fn snapshot_path(root: &Path) -> std::path::PathBuf {
        root.join(".codeline").join("index.json")
    }

    /// The `.codeline` directory may be used: absent, or a real directory.
    /// A symlink (which could point reads or writes outside the repo) or any
    /// other file type is refused.
    pub fn state_dir_usable(root: &Path) -> bool {
        match fs::symlink_metadata(root.join(".codeline")) {
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
            Ok(meta) => meta.file_type().is_dir(),
        }
    }

    /// Writes the index snapshot atomically (temp file, then rename). Errors
    /// are returned for the caller to log; a missing snapshot means a rebuild.
    pub fn save(&self, root: &Path) -> Result<()> {
        let snap = Snapshot {
            version: store::SNAPSHOT_VERSION,
            digests: self.digests.entries(),
            stats: self
                .file_stats
                .iter()
                .map(|(f, (m, s))| (f.clone(), *m, *s))
                .collect(),
            // Bodies are not stored; they are byte ranges of files on disk
            // and are refilled on load.
            nodes: self
                .graph
                .nodes()
                .map(|n| {
                    let mut dto = store::NodeDto::from_node(n);
                    dto.body = String::new();
                    dto
                })
                .collect(),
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
        if !Self::state_dir_usable(root) {
            anyhow::bail!(
                "{} is a symlink or not a directory; not saving (the index stays in memory)",
                root.join(".codeline").display()
            );
        }
        let path = Self::snapshot_path(root);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        // Refuse a symlinked index.json or temp file, too.
        let tmp = path.with_extension("tmp");
        for p in [&path, &tmp] {
            if fs::symlink_metadata(p).map_or(false, |m| m.file_type().is_symlink()) {
                anyhow::bail!("{} is a symlink; not saving", p.display());
            }
        }
        fs::write(&tmp, serde_json::to_vec(&snap)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Restores the index from its snapshot. Returns `None` if the snapshot is
    /// missing, unreadable, or a different version. Follow with `refresh()`
    /// to pick up changes made on disk since the snapshot.
    ///
    /// The snapshot is not trusted: if it names any path that is absolute,
    /// contains `..` or `\`, or that the walker would not list (ignored,
    /// a symlink, deleted, outside the repo), or a text range that is not
    /// UTF-8, it is discarded (`None`) and the caller rebuilds. If
    /// `.codeline` is a symlink, nothing is read from it.
    pub fn load(root: &Path) -> Option<Index> {
        if !Self::state_dir_usable(root) {
            eprintln!(
                "codeline: warning: {} is a symlink or not a directory; ignoring it, \
                 building the index in memory without saving",
                root.join(".codeline").display()
            );
            return None;
        }
        let path = Self::snapshot_path(root);
        if fs::symlink_metadata(&path).map_or(false, |m| m.file_type().is_symlink()) {
            eprintln!("codeline: warning: {} is a symlink; ignoring it", path.display());
            return None;
        }
        let bytes = fs::read(&path).ok()?;
        let snap: Snapshot = serde_json::from_slice(&bytes).ok()?;
        if snap.version != store::SNAPSHOT_VERSION {
            return None;
        }
        if let Err(bad) = snapshot_paths_trusted(root, &snap) {
            eprintln!("codeline: snapshot names a path the walker does not list (`{bad}`); rebuilding");
            return None;
        }

        let mut index = Index::empty();
        for (f, h) in snap.digests {
            index.digests.insert(f, h);
        }
        for (f, m, s) in snap.stats {
            index.file_stats.insert(f, (m, s));
        }
        // Refill bodies from disk, one read per file. Files changed since the
        // snapshot are re-extracted by the following refresh.
        let mut by_file: HashMap<String, Vec<store::NodeDto>> = HashMap::new();
        for dto in snap.nodes {
            by_file.entry(dto.file.clone()).or_default().push(dto);
        }
        for (file, dtos) in by_file {
            let bytes = fs::read(root.join(&file)).unwrap_or_default();
            for mut dto in dtos {
                let carries_text = !(dto.kind == crate::types::SymbolKind::File
                    && dto.lang != lang::TEXT_LANG)
                    && dto.kind != crate::types::SymbolKind::Dir;
                if carries_text {
                    if let Some(slice) = bytes.get(dto.span.start_byte..dto.span.end_byte) {
                        // A range that is not UTF-8 means the snapshot does not
                        // match the file; rebuild rather than shift offsets.
                        dto.body = std::str::from_utf8(slice).ok()?.to_string();
                    }
                }
                index.graph.add_node(dto.into_node()?);
            }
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

    /// Every call site that resolves to `target`, as `(file, name_byte)` where
    /// `name_byte` is the start of the callee's name token. Used by rename;
    /// only sites that resolve to `target` are included.
    pub fn call_sites_of(&self, target: &str) -> Vec<(String, usize)> {
        self.call_refs_of(target).into_iter().map(|(f, at, _)| (f, at)).collect()
    }

    /// Like `call_sites_of`, plus each call's receiver name (`x` in `x.f()`).
    pub fn call_refs_of(&self, target: &str) -> Vec<(String, usize, Option<String>)> {
        let Some(node) = self.graph.node(target) else { return Vec::new() };
        let name = node.name.clone();
        let table = SymbolTable::new(&self.graph);
        let facts = self.facts();
        let (_, bases) = resolve::resolve_heritage(&table, &facts);
        let mut out = Vec::new();
        let mut files: Vec<&String> = self.file_refs.keys().collect();
        files.sort();
        let refs: Vec<&RawRef> = files
            .iter()
            .flat_map(|f| self.file_refs[f.as_str()].iter().filter(|r| r.name == name))
            .collect();
        for (r, res) in refs.iter().zip(resolve::resolve_refs(&table, &refs, &facts, &bases)) {
            if res.map_or(false, |(_, to)| to == *target) {
                out.push((r.file.clone(), r.name_byte, r.receiver.clone()));
            }
        }
        out
    }

    /// Per-language call resolution counts: total call sites, resolved sites,
    /// and unresolved sites classified by the number of same-named callable
    /// candidates and whether the call is a method call.
    pub fn resolution_audit(&self) -> std::collections::BTreeMap<&'static str, [usize; 6]> {
        // [sites, resolved, not_in_repo, ambiguous_name, unknown_receiver, other]
        let table = SymbolTable::new(&self.graph);
        let facts = self.facts();
        let (_, bases) = resolve::resolve_heritage(&table, &facts);
        let mut names: HashMap<&str, usize> = HashMap::new();
        for n in self.graph.nodes().filter(|n| n.kind.is_callable()) {
            *names.entry(n.name.as_str()).or_default() += 1;
        }
        let mut files: Vec<&String> = self.file_refs.keys().collect();
        files.sort();
        let refs: Vec<&RawRef> = files.iter().flat_map(|f| self.file_refs[f.as_str()].iter()).collect();
        let mut out: std::collections::BTreeMap<&'static str, [usize; 6]> = Default::default();
        for (r, res) in refs.iter().zip(resolve::resolve_refs(&table, &refs, &facts, &bases)) {
            let row = out.entry(r.lang).or_default();
            row[0] += 1;
            if res.is_some() {
                row[1] += 1;
                continue;
            }
            let cands = names.get(r.name.as_str()).copied().unwrap_or(0);
            let slot = if cands == 0 {
                2
            } else if cands > 1 && !r.method {
                3
            } else if r.method {
                4
            } else {
                5
            };
            row[slot] += 1;
        }
        out
    }

    /// Call sites named `name` that did not resolve to any symbol (for
    /// example an ambiguous name or an unknown receiver type), as
    /// `(file, site_byte)`.
    pub fn unresolved_calls_named(&self, name: &str) -> Vec<(String, usize)> {
        let table = SymbolTable::new(&self.graph);
        let facts = self.facts();
        let (_, bases) = resolve::resolve_heritage(&table, &facts);
        let mut out = Vec::new();
        let mut files: Vec<&String> = self.file_refs.keys().collect();
        files.sort();
        let refs: Vec<&RawRef> = files
            .iter()
            .flat_map(|f| self.file_refs[f.as_str()].iter().filter(|r| r.name == name))
            .collect();
        for (r, res) in refs.iter().zip(resolve::resolve_refs(&table, &refs, &facts, &bases)) {
            if res.is_none() {
                out.push((r.file.clone(), r.site_byte));
            }
        }
        out
    }

    /// Import statements that bring in exactly `target`, as `(file,
    /// name_byte)` of the imported-name token. Another module's same-named
    /// symbol, the module path itself, and aliases are never included.
    pub fn import_sites_of(&self, target: &str) -> Vec<(String, usize)> {
        let Some(node) = self.graph.node(target) else { return Vec::new() };
        let table = SymbolTable::new(&self.graph);
        let facts = self.facts();
        let mut out = Vec::new();
        let mut files: Vec<&String> = self.file_imports.keys().collect();
        files.sort();
        for file in files {
            for imp in self.file_imports[file.as_str()].iter().filter(|i| i.target == node.name) {
                let Some(byte) = imp.name_byte else { continue };
                if resolve::import_target(&table, &facts, file, imp).as_deref() == Some(target) {
                    out.push((file.clone(), byte));
                }
            }
        }
        out
    }

    /// Files with an import whose local name or target is `name`, sorted.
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

    /// Rebuilds the directory skeleton from the current file set: one Dir node
    /// per directory (id `src/app/`) and CONTAINS edges dir -> subdir and
    /// dir -> file. Stale Dir nodes are removed.
    fn rebuild_skeleton(&mut self) {
        let files: Vec<String> = self.digests.entries().into_iter().map(|(f, _)| f).collect();
        let mut dirs: BTreeSet<String> = BTreeSet::new();
        let mut links: Vec<(String, String)> = Vec::new(); // (dir id, child id)
        let mut entries: HashMap<String, usize> = HashMap::new();
        for f in &files {
            let mut child = f.clone();
            let mut path = f.as_str();
            while let Some((parent, _)) = path.rsplit_once('/') {
                let dir_id = format!("{parent}/");
                let first_visit = dirs.insert(dir_id.clone());
                links.push((dir_id.clone(), child.clone()));
                *entries.entry(dir_id.clone()).or_default() += 1;
                if !first_visit {
                    break; // ancestors were linked when this dir was first seen
                }
                child = dir_id;
                path = parent;
            }
        }

        let stale: Vec<String> = self
            .graph
            .nodes()
            .filter(|n| n.kind == SymbolKind::Dir && !dirs.contains(&n.id))
            .map(|n| n.id.clone())
            .collect();
        for d in stale {
            self.graph.remove_file(&d);
        }
        self.graph.retain_edges(|e| !(e.kind == EdgeKind::Contains && is_dir_id(&e.from)));

        for d in &dirs {
            let name = d.trim_end_matches('/').rsplit('/').next().unwrap_or("").to_string();
            let n = entries.get(d).copied().unwrap_or(0);
            self.graph.add_node(Node {
                id: d.clone(),
                kind: SymbolKind::Dir,
                name,
                file: d.clone(),
                span: Span { start_byte: 0, end_byte: 0, start_line: 0, end_line: 0 },
                signature: format!("directory, {n} entries"),
                body: String::new(),
                decl_byte: 0,
                ret_type: String::new(),
                content_hash: [0; 32],
                lang: lang::DIR_LANG,
            });
        }
        links.sort();
        links.dedup();
        for (dir, child) in links {
            self.graph.add_edge(Edge { from: dir, to: child, kind: EdgeKind::Contains });
        }
    }

    /// Merges one file's extraction output into the graph and side tables.
    fn absorb_artifacts(&mut self, rel: String, art: FileArtifacts) {
        for node in art.nodes {
            self.graph.add_node(node);
        }
        for (parent, child) in art.contains {
            self.graph.add_edge(Edge { from: parent, to: child, kind: EdgeKind::Contains });
        }
        self.file_refs.insert(rel.clone(), art.refs);
        self.file_imports.insert(rel.clone(), art.imports);
        self.file_heritage.insert(rel.clone(), art.heritage);
        self.file_bindings.insert(rel.clone(), art.bindings);
        self.file_reexports.insert(rel.clone(), art.reexports);
        self.file_style_refs.insert(rel, art.style_refs);
    }

    /// Python source roots of the current file set.
    fn python_roots(&self) -> BTreeSet<String> {
        let files: Vec<String> = self
            .digests
            .entries()
            .into_iter()
            .map(|(f, _)| f)
            .filter(|f| lang::detect(Path::new(f)).map_or(false, |l| l.name == "python"))
            .collect();
        resolve::python_source_roots(files.iter().map(String::as_str))
    }

    /// Names whose meaning as a type source may have changed, and field
    /// names whose type may have changed. Starts from `affected` and adds
    /// every function whose declared return type is such a name, until
    /// nothing grows; a field is added when one of its bindings names such a
    /// name, or when a touched file binds it (`fields` on entry).
    fn type_dependencies(
        &self,
        affected: &HashSet<String>,
        mut fields: HashSet<String>,
    ) -> (HashSet<String>, HashSet<String>) {
        let mut names = affected.clone();
        loop {
            let mut grew = false;
            for n in self.graph.nodes() {
                if !n.ret_type.is_empty() && names.contains(&n.ret_type) && names.insert(n.name.clone()) {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        for bindings in self.file_bindings.values() {
            for b in bindings {
                if let Some(field) = field_name(&b.var) {
                    if !fields.contains(field) && binding_names(b).any(|n| names.contains(n)) {
                        fields.insert(field.to_string());
                    }
                }
            }
        }
        (names, fields)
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

/// Text files larger than this get a File node without their text.
const TEXT_BODY_CAP: u64 = 512 * 1024;

fn is_dir_id(id: &str) -> bool {
    id.ends_with('/')
}

/// Change-detection digest of a file: a hash of its bytes, or for files over
/// `walk::MAX_FILE_BYTES`, a hash of its size and mtime.
fn digest_of(abs: &Path, size: u64, mtime_ns: i128) -> Option<[u8; 32]> {
    if size > walk::MAX_FILE_BYTES {
        return Some(hashing::hash_bytes(format!("stat:{size}:{mtime_ns}").as_bytes()));
    }
    fs::read(abs).ok().map(|b| hashing::hash_bytes(&b))
}

/// Reads and extracts one file: a supported language, a vendored/generated
/// file, a plain text file, or a binary or oversized file (File node only).
/// Returns `None` if the file cannot be read. The hash covers raw bytes so it
/// matches `digest_of`, which `refresh` uses.
fn load_file(abs: &Path, rel: &str, size: u64, mtime_ns: i128) -> Option<([u8; 32], FileArtifacts)> {
    if size > walk::MAX_FILE_BYTES {
        return Some((digest_of(abs, size, mtime_ns)?, extract::extract_opaque(rel, size)));
    }
    let bytes = fs::read(abs).ok()?;
    let hash = hashing::hash_bytes(&bytes);
    if walk::is_vendored(rel, Some(&bytes)) {
        let mut art = extract::extract_opaque(rel, bytes.len() as u64);
        if let Some(n) = art.nodes.first_mut() {
            n.signature = format!("vendored/generated file, {} bytes (not indexed)", bytes.len());
        }
        return Some((hash, art));
    }
    if let Some(language) = lang::detect(abs) {
        // Spans are byte offsets into the file. A lossy decode would replace
        // each invalid byte with a 3-byte U+FFFD and shift every later
        // offset, so reads and edits would address the wrong bytes. Such
        // files are indexed whole and opaque: no symbols, not editable.
        let Ok(source) = std::str::from_utf8(&bytes) else {
            let mut art = extract::extract_opaque(rel, bytes.len() as u64);
            if let Some(n) = art.nodes.first_mut() {
                n.signature = format!(
                    "{} file that is not valid UTF-8, {} bytes (not indexed, not editable)",
                    language.name,
                    bytes.len()
                );
            }
            return Some((hash, art));
        };
        return Some((hash, extract::extract(rel, language, source)));
    }
    let is_text = !bytes.iter().take(8192).any(|&b| b == 0) && std::str::from_utf8(&bytes).is_ok();
    let art = if is_text && (bytes.len() as u64) <= TEXT_BODY_CAP {
        extract::extract_text(rel, std::str::from_utf8(&bytes).unwrap_or(""))
    } else {
        extract::extract_opaque(rel, bytes.len() as u64)
    };
    Some((hash, art))
}

/// A repo-relative path as the walker writes it: not empty, not absolute,
/// forward slashes only, no `.`, `..` or empty segments, no NUL.
fn is_plain_rel_path(p: &str) -> bool {
    !p.is_empty()
        && !p.starts_with('/')
        && !p.contains('\\')
        && !p.contains('\0')
        && !(p.len() >= 2 && p.as_bytes()[1] == b':') // `C:...`
        && p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Checks every path a snapshot names against what the walker lists now.
/// `Err(path)` names the first one that is malformed or not listed.
fn snapshot_paths_trusted(root: &Path, snap: &Snapshot) -> std::result::Result<(), String> {
    let files: HashSet<String> = walk::walk(root).into_iter().map(|d| d.rel_path).collect();
    let mut dirs: HashSet<String> = HashSet::new();
    for f in &files {
        let mut p = f.as_str();
        while let Some((parent, _)) = p.rsplit_once('/') {
            if !dirs.insert(format!("{parent}/")) {
                break;
            }
            p = parent;
        }
    }
    let file_ok = |f: &str| is_plain_rel_path(f) && files.contains(f);
    let check = |f: &str| if file_ok(f) { Ok(()) } else { Err(f.to_string()) };

    for (f, _) in &snap.digests {
        check(f)?;
    }
    for (f, _, _) in &snap.stats {
        check(f)?;
    }
    for n in &snap.nodes {
        if n.kind == SymbolKind::Dir {
            let ok = n.id == n.file
                && is_plain_rel_path(n.file.trim_end_matches('/'))
                && dirs.contains(&n.file);
            if !ok {
                return Err(n.file.clone());
            }
            continue;
        }
        check(&n.file)?;
        // The id embeds the file path; it must name the same file.
        if n.id != n.file && !n.id.starts_with(&format!("{}#", n.file)) {
            return Err(n.id.clone());
        }
    }
    for (f, refs) in &snap.refs {
        check(f)?;
        for r in refs {
            check(&r.file)?;
        }
    }
    for f in snap
        .imports
        .iter()
        .map(|(f, _)| f)
        .chain(snap.heritage.iter().map(|(f, _)| f))
        .chain(snap.bindings.iter().map(|(f, _)| f))
        .chain(snap.reexports.iter().map(|(f, _)| f))
        .chain(snap.style_refs.iter().map(|(f, _)| f))
    {
        check(f)?;
    }
    Ok(())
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

/// Whether this type's inheritance chain, under the old or new structure,
/// passes through any touched file. Limited to 8 levels.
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

/// The field a `self.x` / `this.x` binding path names (`x`).
fn field_name(var: &str) -> Option<&str> {
    var.strip_prefix("self.")
        .or_else(|| var.strip_prefix("this."))
        .map(|rest| rest.split('.').next().unwrap_or(rest))
}

/// The names a binding's type source mentions: `~Repo.make` → `Repo`, `make`.
fn binding_names(b: &Binding) -> impl Iterator<Item = &str> {
    b.ctor.trim_start_matches('~').split('.').filter(|s| !s.is_empty())
}

/// Sorts refs by file and site byte so resolution order, and therefore edge
/// order, is deterministic.
fn sort_refs(refs: &mut [RawRef]) {
    refs.sort_by(|a, b| a.file.cmp(&b.file).then(a.site_byte.cmp(&b.site_byte)));
}
