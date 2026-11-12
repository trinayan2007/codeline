//! The mask — the write-through editing surface over the codebase.
//!
//! The AI never touches files. It reads code-bearing nodes and writes through
//! guarded, transactional operations addressed by stable symbol id:
//!
//! ```text
//!   read(id)                        → body + content_hash (the CAS handle)
//!   replace_body(id, code, hash)    → splice + graph update + blast radius
//!   add_symbol(file, code, anchor)  → insert new code, node materializes
//!   delete_symbol(id, hash)         → remove span
//!   rename(id, new_name)            → graph-aware multi-file rewrite
//!   undo()                          → restore the previous transaction
//! ```
//!
//! Every mutating operation runs the same discipline:
//!   1. **Read-repair.** `refresh()` reconciles any human/git edits first
//!      (O(change), milliseconds) so we always operate on current truth.
//!   2. **CAS guard.** The caller proves it saw the current version by echoing
//!      the node's `content_hash`. Mismatch → rejected with the fresh body.
//!      "AI edits from a stale memory of the code" becomes impossible.
//!   3. **Atomic splice.** Byte-range replacement, written temp-file + rename.
//!      Everything outside the span is untouched *by construction*.
//!   4. **Same-transaction graph update.** `Index::update` re-absorbs the file;
//!      stable ids keep every unrelated edge alive. The index cannot go stale
//!      because the write path runs through it.
//!   5. **Receipt.** The new hash + the blast radius, so the caller learns what
//!      it may have broken *now*, not three turns later when tests fail.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use serde::Serialize;

use crate::graph::ImpactHit;
use crate::pipeline::Index;
use crate::search::SearchIndex;
use crate::types::{EdgeKind, Node};

/// Reject an edit before it touches disk if the resulting file wouldn't parse
/// cleanly. Tree-sitter always produces a tree — error nodes and all — so
/// `has_error()` is a cheap, reliable "did this edit break the syntax" check.
/// A write-through editing surface earns its CAS/undo guarantees by catching
/// this *before* committing, not by reporting the damage after the fact.
fn check_syntax(file: &str, bytes: &[u8]) -> Result<()> {
    let Some(lang) = crate::lang::detect(Path::new(file)) else {
        return Ok(()); // unrecognized extension — nothing to validate against
    };
    let source = std::str::from_utf8(bytes)
        .map_err(|_| anyhow!("edit produces invalid UTF-8 in `{file}` — nothing was written"))?;
    let Some(tree) = crate::parse::parse(lang, source) else {
        return Ok(()); // parser init failure, not a syntax issue — don't block on it
    };
    if tree.root_node().has_error() {
        bail!(
            "edit introduces a syntax error in `{file}` — nothing was written; \
             fix the code and try again (use read to see the current body)"
        );
    }
    Ok(())
}

/// Call sites at or above this confidence get rewritten by `rename`; the rest
/// are reported for review instead of touched.
const RENAME_CONFIDENCE: f32 = 0.8;
/// How many blast-radius entries a receipt carries.
const IMPACT_LIMIT: usize = 25;
const IMPACT_DEPTH: u32 = 3;

pub struct Mask {
    pub index: Index,
    root: PathBuf,
    /// Previous bytes of the files touched by the last transaction.
    /// `None` = the file did not exist before (undo deletes it).
    undo: Vec<(String, Option<Vec<u8>>)>,
    /// BM25 index, rebuilt lazily whenever the tree's root digest moves.
    search_index: Option<SearchIndex>,
}

// ---------------------------------------------------------------------------
// Receipts — what the AI gets back from every operation
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct NodeView {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub lines: String,
    pub content_hash: String,
    pub body: String,
}

#[derive(Debug, Serialize)]
pub struct SearchHit {
    pub id: String,
    pub kind: String,
    pub signature: String,
    pub file: String,
    pub line: u32,
}

#[derive(Debug, Serialize)]
pub struct RelatedSymbol {
    pub id: String,
    pub relation: String,
    pub confidence: f32,
    pub signature: String,
}

#[derive(Debug, Serialize)]
pub struct ContextView {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub lines: String,
    pub signature: String,
    pub content_hash: String,
    pub related: Vec<RelatedSymbol>,
}

#[derive(Debug, Serialize)]
pub struct EditReceipt {
    pub ok: bool,
    pub symbol: String,
    /// New CAS handle after the edit (absent if the symbol disappeared).
    pub new_hash: Option<String>,
    /// True when the edit changed the definition's name — the old id is gone.
    pub id_changed: bool,
    /// Ids now rooted where the old symbol was, when `id_changed`.
    pub new_ids: Vec<String>,
    /// Who may be affected: the blast radius, best-confidence-first paths.
    pub impact: Vec<ImpactHit>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RenameReceipt {
    pub ok: bool,
    pub new_id: Option<String>,
    pub rewritten_sites: usize,
    pub files_changed: Vec<String>,
    /// Sites that resolve here below the confidence bar — NOT touched.
    pub skipped_low_confidence: Vec<String>,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------

impl Mask {
    pub fn open(root: &Path) -> Result<Mask> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        // Warm start: restore the snapshot and reconcile drift (mtime
        // fast-path makes that a stat sweep). Any load problem → full build.
        let index = match Index::load(&root) {
            Some(mut cached) => {
                cached.refresh(&root)?;
                cached
            }
            None => {
                let built = Index::build(&root)?;
                if let Err(e) = built.save(&root) {
                    eprintln!("sharingan: could not write snapshot: {e}");
                }
                built
            }
        };
        Ok(Mask { index, root, undo: Vec::new(), search_index: None })
    }

    /// Persist the snapshot after a mutation. Failure is logged, not fatal —
    /// the snapshot is a cache.
    fn persist(&self) {
        if let Err(e) = self.index.save(&self.root) {
            eprintln!("sharingan: could not write snapshot: {e}");
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read-repair: fold any external (human/git) edits into the graph before
    /// operating. Cheap because updates are O(change).
    pub fn sync(&mut self) -> Result<(usize, usize)> {
        self.index.refresh(&self.root)
    }

    /// Is there a transaction that `undo()` could revert?
    pub fn undo_available(&self) -> bool {
        !self.undo.is_empty()
    }

    // -- reading ------------------------------------------------------------

    pub fn read(&mut self, id: &str) -> Result<NodeView> {
        self.sync()?;
        let node = self.node(id)?;
        Ok(NodeView {
            id: node.id.clone(),
            kind: format!("{:?}", node.kind),
            file: node.file.clone(),
            lines: format!("{}-{}", node.span.start_line + 1, node.span.end_line + 1),
            content_hash: hex(&node.content_hash),
            body: node.body.clone(),
        })
    }

    /// Ranked symbol search: exact/substring name matching fused with BM25
    /// over camelCase/snake_case-split tokens (reciprocal rank fusion), so
    /// both `getUserById` and "fetch user by id" style queries land.
    /// Deterministic.
    pub fn search(&mut self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        self.sync()?;

        // Lane 1: name/id/signature substring ranking.
        let q = query.to_lowercase();
        let mut lexical: Vec<(i32, &str)> = self
            .index
            .graph
            .nodes()
            .filter_map(|n| {
                let name = n.name.to_lowercase();
                let score = if name == q {
                    100
                } else if name.contains(&q) {
                    60
                } else if n.id.to_lowercase().contains(&q) {
                    40
                } else if n.signature.to_lowercase().contains(&q) {
                    20
                } else {
                    return None;
                };
                Some((score, n.id.as_str()))
            })
            .collect();
        lexical.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));

        // Lane 2: BM25 over split identifiers + signatures + body heads.
        // Rebuild only when the tree actually changed.
        let root = self.index.digests.root();
        if self.search_index.as_ref().map(|s| s.built_from) != Some(root) {
            self.search_index = Some(SearchIndex::build(&self.index.graph, root));
        }
        let bm25 = self
            .search_index
            .as_ref()
            .map(|s| s.query(query, limit * 4))
            .unwrap_or_default();

        // Reciprocal rank fusion. Exact name matches stay pinned on top.
        const RRF_K: f32 = 60.0;
        let mut fused: std::collections::HashMap<&str, f32> = Default::default();
        for (rank, (score, id)) in lexical.iter().enumerate() {
            let pin = if *score == 100 { 1.0 } else { 0.0 };
            *fused.entry(*id).or_default() += pin + 1.0 / (RRF_K + rank as f32);
        }
        for (rank, (id, _)) in bm25.iter().enumerate() {
            *fused.entry(id.as_str()).or_default() += 1.0 / (RRF_K + rank as f32);
        }
        let mut ranked: Vec<(&str, f32)> = fused.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.0.cmp(b.0))
        });

        Ok(ranked
            .into_iter()
            .take(limit)
            .filter_map(|(id, _)| self.index.graph.node(id))
            .map(|n| SearchHit {
                id: n.id.clone(),
                kind: format!("{:?}", n.kind),
                signature: n.signature.clone(),
                file: n.file.clone(),
                line: n.span.start_line + 1,
            })
            .collect())
    }

    /// 360° view: the symbol plus everything it relates to, one payload —
    /// callers, callees, containment, inheritance, overrides.
    pub fn context(&mut self, id: &str) -> Result<ContextView> {
        self.sync()?;
        let node = self.node(id)?.clone();
        let mut related = Vec::new();
        let mut push = |other: &str, relation: &str, confidence: f32| {
            let signature = self
                .index
                .graph
                .node(other)
                .map(|n| n.signature.clone())
                .unwrap_or_default();
            related.push(RelatedSymbol {
                id: other.to_string(),
                relation: relation.to_string(),
                confidence,
                signature,
            });
        };
        for e in self.index.graph.out_edges(id) {
            let rel = match e.kind {
                EdgeKind::Calls => "calls",
                EdgeKind::Contains => "contains",
                EdgeKind::Extends => "extends",
                EdgeKind::Implements => "implements",
                EdgeKind::Overrides => "overrides",
                EdgeKind::Imports => "imports",
            };
            push(&e.to, rel, e.confidence);
        }
        for e in self.index.graph.in_edges(id) {
            let rel = match e.kind {
                EdgeKind::Calls => "called_by",
                EdgeKind::Contains => "member_of",
                EdgeKind::Extends => "extended_by",
                EdgeKind::Implements => "implemented_by",
                EdgeKind::Overrides => "overridden_by",
                EdgeKind::Imports => "imported_by",
            };
            push(&e.from, rel, e.confidence);
        }
        related.sort_by(|a, b| a.relation.cmp(&b.relation).then_with(|| a.id.cmp(&b.id)));
        Ok(ContextView {
            id: node.id.clone(),
            kind: format!("{:?}", node.kind),
            file: node.file.clone(),
            lines: format!("{}-{}", node.span.start_line + 1, node.span.end_line + 1),
            signature: node.signature.clone(),
            content_hash: hex(&node.content_hash),
            related,
        })
    }

    pub fn impact(&mut self, id: &str, depth: u32) -> Result<Vec<ImpactHit>> {
        self.sync()?;
        self.node(id)?; // exist check with a helpful error
        Ok(self.index.graph.impact(id, depth))
    }

    // -- writing ------------------------------------------------------------

    /// The workhorse: CAS-guarded body replacement.
    pub fn replace_body(
        &mut self,
        id: &str,
        new_code: &str,
        expected_hash: &str,
    ) -> Result<EditReceipt> {
        self.sync()?;
        let node = self.node(id)?.clone();
        if hex(&node.content_hash) != expected_hash.to_lowercase() {
            bail!(
                "stale hash for `{id}` — the symbol changed since you read it. \
                 Re-read it; current body:\n{}",
                node.body
            );
        }
        let (start, end) = (node.span.start_byte, node.span.end_byte);
        let file = node.file.clone();
        let mut bytes = self.read_file(&file)?;
        if end > bytes.len() {
            bail!("index out of sync with disk for `{file}` — run refresh and retry");
        }

        bytes.splice(start..end, new_code.bytes());
        check_syntax(&file, &bytes)?;

        self.begin_undo(&[file.clone()])?;
        self.write_atomic(&file, &bytes)?;
        self.index.update(&self.root, &[file.clone()], &[])?;
        self.persist();

        self.receipt_for(id, &node)
    }

    /// Insert a new top-level symbol. `anchor` is `"end"` (default) or
    /// `"after:<symbol_id>"`. Creates the file if it doesn't exist.
    pub fn add_symbol(&mut self, file: &str, code: &str, anchor: &str) -> Result<EditReceipt> {
        self.sync()?;
        let existing = self.read_file(file).ok();
        let mut bytes = existing.clone().unwrap_or_default();

        let insert_at = if let Some(target) = anchor.strip_prefix("after:") {
            let n = self.node(target)?;
            if n.file != file {
                bail!("anchor `{target}` lives in `{}`, not `{file}`", n.file);
            }
            n.span.end_byte
        } else {
            bytes.len() // "end"
        };

        let mut insert = String::new();
        if insert_at > 0 {
            insert.push_str("\n\n");
        }
        insert.push_str(code.trim_end());
        insert.push('\n');

        bytes.splice(insert_at..insert_at, insert.bytes());
        check_syntax(file, &bytes)?;

        self.begin_undo_raw(vec![(file.to_string(), existing)])?;
        self.write_atomic(file, &bytes)?;
        self.index.update(&self.root, &[file.to_string()], &[])?;
        self.persist();

        // Report the node(s) that materialized in the inserted region.
        let new_ids: Vec<String> = self
            .index
            .graph
            .nodes()
            .filter(|n| {
                n.file == file
                    && n.span.start_byte >= insert_at
                    && n.span.end_byte <= insert_at + insert.len()
            })
            .map(|n| n.id.clone())
            .collect();
        let mut new_ids = new_ids;
        new_ids.sort();
        Ok(EditReceipt {
            ok: true,
            symbol: new_ids.first().cloned().unwrap_or_default(),
            new_hash: new_ids
                .first()
                .and_then(|i| self.index.graph.node(i))
                .map(|n| hex(&n.content_hash)),
            id_changed: false,
            new_ids,
            impact: Vec::new(),
            warnings: Vec::new(),
        })
    }

    pub fn delete_symbol(&mut self, id: &str, expected_hash: &str) -> Result<EditReceipt> {
        self.sync()?;
        let node = self.node(id)?.clone();
        if hex(&node.content_hash) != expected_hash.to_lowercase() {
            bail!("stale hash for `{id}` — re-read it before deleting");
        }
        // Capture the blast radius BEFORE the node disappears.
        let impact = self.index.graph.impact(id, IMPACT_DEPTH);
        let file = node.file.clone();
        let mut bytes = self.read_file(&file)?;
        let (start, mut end) = (node.span.start_byte, node.span.end_byte);
        // Swallow one trailing newline so we don't leave a blank hole.
        if bytes.get(end) == Some(&b'\n') {
            end += 1;
        }
        bytes.splice(start..end, std::iter::empty());
        check_syntax(&file, &bytes)?;

        self.begin_undo(&[file.clone()])?;
        self.write_atomic(&file, &bytes)?;
        self.index.update(&self.root, &[file.clone()], &[])?;
        self.persist();

        let mut warnings = Vec::new();
        if !impact.is_empty() {
            warnings.push(format!(
                "{} symbols still referenced the deleted code — check the impact list",
                impact.len()
            ));
        }
        Ok(EditReceipt {
            ok: true,
            symbol: id.to_string(),
            new_hash: None,
            id_changed: true,
            new_ids: Vec::new(),
            impact: truncate_impact(impact),
            warnings,
        })
    }

    /// Graph-aware rename: rewrites the definition, every call site that
    /// resolves here with confidence ≥ 0.8, and import statements binding the
    /// name. Lower-confidence sites are reported, not touched.
    pub fn rename(&mut self, id: &str, new_name: &str) -> Result<RenameReceipt> {
        self.sync()?;
        if !is_identifier(new_name) {
            bail!("`{new_name}` is not a valid identifier");
        }
        let node = self.node(id)?.clone();
        let old_name = node.name.clone();
        if old_name == new_name {
            bail!("`{id}` is already named `{new_name}`");
        }

        // Collect every rewrite site as (file, byte_of_name_occurrence).
        let mut sites: Vec<(String, usize)> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();

        // 1. The definition: first whole-word occurrence of the name in the
        //    definition's first line.
        let def_off = find_word(node.body.as_bytes(), old_name.as_bytes(), 0)
            .ok_or_else(|| anyhow!("could not locate the name in the definition"))?;
        sites.push((node.file.clone(), node.span.start_byte + def_off));

        // 2. Call sites, from per-site resolution. `site_byte` is the start of
        //    the call expression (`obj.foo()` points at `obj`), so locate the
        //    name within a short window after it.
        for (file, site_byte, conf) in self.index.call_sites_of(id) {
            if conf < RENAME_CONFIDENCE {
                skipped.push(format!("{file}@{site_byte} (confidence {conf:.2})"));
                continue;
            }
            let bytes = self.read_file(&file)?;
            let window_end = (site_byte + 200).min(bytes.len());
            if let Some(off) = find_word(&bytes[..window_end], old_name.as_bytes(), site_byte) {
                sites.push((file, off));
            }
        }

        // 3. Import statements binding the name (`from a import x`, `use ..`).
        for file in self.index.files_importing(&old_name) {
            let bytes = self.read_file(&file)?;
            for off in import_line_occurrences(&bytes, old_name.as_bytes()) {
                sites.push((file.clone(), off));
            }
        }

        sites.sort();
        sites.dedup();

        // Apply per file, splicing bottom-up so offsets stay valid. Compute and
        // validate every file's new content before writing any of them — a
        // multi-file rename should not leave some files rewritten and others
        // untouched just because the last file happened to break syntax.
        let mut by_file: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
        for (f, b) in &sites {
            by_file.entry(f.clone()).or_default().push(*b);
        }
        let files: Vec<String> = by_file.keys().cloned().collect();

        let mut new_contents: Vec<(String, Vec<u8>)> = Vec::new();
        for (file, mut offs) in by_file {
            let mut bytes = self.read_file(&file)?;
            offs.sort_unstable_by(|a, b| b.cmp(a));
            for off in offs {
                bytes.splice(off..off + old_name.len(), new_name.bytes());
            }
            check_syntax(&file, &bytes)?;
            new_contents.push((file, bytes));
        }

        self.begin_undo(&files)?;
        for (file, bytes) in &new_contents {
            self.write_atomic(file, bytes)?;
        }
        self.index.update(&self.root, &files, &[])?;
        self.persist();

        let new_id = self
            .index
            .graph
            .nodes()
            .find(|n| {
                n.file == node.file && n.name == new_name && n.span.start_byte == node.span.start_byte
            })
            .map(|n| n.id.clone());

        let mut warnings = Vec::new();
        if !skipped.is_empty() {
            warnings.push("low-confidence call sites were NOT rewritten — review them".into());
        }
        Ok(RenameReceipt {
            ok: true,
            new_id,
            rewritten_sites: sites.len(),
            files_changed: files,
            skipped_low_confidence: skipped,
            warnings,
        })
    }

    /// Restore every file touched by the last transaction, then re-sync.
    pub fn undo(&mut self) -> Result<Vec<String>> {
        if self.undo.is_empty() {
            bail!("nothing to undo");
        }
        let entries = std::mem::take(&mut self.undo);
        let mut restored = Vec::new();
        for (file, old) in entries {
            let abs = self.root.join(&file);
            match old {
                Some(bytes) => {
                    self.write_atomic(&file, &bytes)?;
                }
                None => {
                    let _ = fs::remove_file(&abs);
                }
            }
            restored.push(file);
        }
        self.sync()?;
        self.persist();
        Ok(restored)
    }

    // -- internals ------------------------------------------------------------

    fn node(&self, id: &str) -> Result<&Node> {
        self.index.graph.node(id).ok_or_else(|| {
            anyhow!("unknown symbol `{id}` — use search to find the exact id")
        })
    }

    fn read_file(&self, rel: &str) -> Result<Vec<u8>> {
        fs::read(self.root.join(rel)).map_err(|e| anyhow!("cannot read `{rel}`: {e}"))
    }

    /// Snapshot files for undo (existing content or None).
    fn begin_undo(&mut self, files: &[String]) -> Result<()> {
        let entries = files
            .iter()
            .map(|f| (f.clone(), fs::read(self.root.join(f)).ok()))
            .collect();
        self.begin_undo_raw(entries)
    }

    fn begin_undo_raw(&mut self, entries: Vec<(String, Option<Vec<u8>>)>) -> Result<()> {
        self.undo = entries;
        Ok(())
    }

    fn write_atomic(&self, rel: &str, bytes: &[u8]) -> Result<()> {
        let path = self.root.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("sharingan-tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Build the post-edit receipt for `id` (which may have changed identity if
    /// the edit renamed the definition).
    fn receipt_for(&mut self, id: &str, old: &Node) -> Result<EditReceipt> {
        let mut warnings = Vec::new();
        match self.index.graph.node(id) {
            Some(n) => Ok(EditReceipt {
                ok: true,
                symbol: id.to_string(),
                new_hash: Some(hex(&n.content_hash)),
                id_changed: false,
                new_ids: Vec::new(),
                impact: truncate_impact(self.index.graph.impact(id, IMPACT_DEPTH)),
                warnings,
            }),
            None => {
                // The definition's name changed inside the new body: same spot,
                // new id. Point the caller at whatever now starts there.
                let mut new_ids: Vec<String> = self
                    .index
                    .graph
                    .nodes()
                    .filter(|n| n.file == old.file && n.span.start_byte == old.span.start_byte)
                    .map(|n| n.id.clone())
                    .collect();
                new_ids.sort();

                if new_ids.is_empty() {
                    // Nothing parses as a symbol at the old location anymore — the
                    // edit was already written to disk (CAS is "did you write what
                    // you read", not a syntax checker), but it's dishonest to call
                    // this success. Surface it plainly so the caller rolls back
                    // instead of trusting a graph that no longer matches the file.
                    warnings.push(
                        "the edit was written to disk, but no symbol now parses at the old \
                         location — the new code is likely syntactically broken; use undo \
                         to roll back"
                            .into(),
                    );
                    return Ok(EditReceipt {
                        ok: false,
                        symbol: id.to_string(),
                        new_hash: None,
                        id_changed: true,
                        new_ids,
                        impact: Vec::new(),
                        warnings,
                    });
                }

                warnings.push(
                    "the edit changed the symbol's name — callers of the old name were NOT \
                     rewritten; use rename for coordinated renames"
                        .into(),
                );
                Ok(EditReceipt {
                    ok: true,
                    symbol: id.to_string(),
                    new_hash: new_ids
                        .first()
                        .and_then(|i| self.index.graph.node(i))
                        .map(|n| hex(&n.content_hash)),
                    id_changed: true,
                    new_ids,
                    impact: Vec::new(),
                    warnings,
                })
            }
        }
    }
}

fn truncate_impact(mut hits: Vec<ImpactHit>) -> Vec<ImpactHit> {
    hits.truncate(IMPACT_LIMIT);
    hits
}

pub fn hex(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn is_identifier(s: &str) -> bool {
    !s.is_empty()
        && s.chars().next().map_or(false, |c| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// First whole-word occurrence of `word` in `hay` at or after `from`.
fn find_word(hay: &[u8], word: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    while i + word.len() <= hay.len() {
        if &hay[i..i + word.len()] == word {
            let before_ok = i == 0 || !is_word_byte(hay[i - 1]);
            let after_ok =
                i + word.len() == hay.len() || !is_word_byte(hay[i + word.len()]);
            if before_ok && after_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// Whole-word occurrences of `word` on lines that look like import statements
/// (`import`/`from`/`use` keywords) — the sites a rename must also rewrite.
fn import_line_occurrences(bytes: &[u8], word: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut line_start = 0usize;
    for (i, &b) in bytes.iter().chain(std::iter::once(&b'\n')).enumerate() {
        if b != b'\n' {
            continue;
        }
        let end = i.min(bytes.len());
        let line = &bytes[line_start..end];
        let trimmed: &[u8] = {
            let mut t = line;
            while let Some((&f, rest)) = t.split_first() {
                if f == b' ' || f == b'\t' {
                    t = rest;
                } else {
                    break;
                }
            }
            t
        };
        let looks_import = trimmed.starts_with(b"import ")
            || trimmed.starts_with(b"from ")
            || trimmed.starts_with(b"use ")
            || trimmed.starts_with(b"pub use ");
        if looks_import {
            let mut at = 0usize;
            while let Some(off) = find_word(line, word, at) {
                out.push(line_start + off);
                at = off + word.len();
            }
        }
        line_start = i + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_word_matching_respects_boundaries() {
        assert_eq!(find_word(b"helper()", b"helper", 0), Some(0));
        assert_eq!(find_word(b"my_helper()", b"helper", 0), None);
        assert_eq!(find_word(b"helpers()", b"helper", 0), None);
        assert_eq!(find_word(b"x = helper()", b"helper", 0), Some(4));
    }

    #[test]
    fn import_lines_are_found() {
        let src = b"from a import helper\nx = helper()\nuse crate::helper;\n";
        let hits = import_line_occurrences(src, b"helper");
        assert_eq!(hits.len(), 2); // the import and the use, not the call
    }
}
