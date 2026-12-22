//! The mask: read and edit operations over the indexed codebase, addressed
//! by stable node id.
//!
//! Every mutating operation re-syncs the index with disk, checks the caller's
//! `content_hash` against the node, splices the byte range, validates syntax,
//! writes atomically (temp file + rename), updates the index for the touched
//! files, and returns a receipt with the new hash and the impacted callers.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Result};
use serde::Serialize;

use crate::graph::ImpactHit;
use crate::pipeline::Index;
use crate::search::SearchIndex;
use crate::types::{EdgeKind, Node, SymbolKind};

/// Returns an error if `bytes` (the proposed new content of `file`) is not
/// valid UTF-8 or does not parse cleanly. Runs before any write, so a failing
/// edit leaves the file untouched. Files with no known language pass.
fn check_syntax(file: &str, bytes: &[u8]) -> Result<()> {
    let Some(lang) = crate::lang::detect(Path::new(file)) else {
        return Ok(()); // unrecognized extension — nothing to validate against
    };
    let source = std::str::from_utf8(bytes)
        .map_err(|_| anyhow!("edit produces invalid UTF-8 in `{file}` — nothing was written"))?;
    let Some(tree) = crate::parse::parse(lang, source) else {
        return Ok(()); // parser initialization failed; not treated as a syntax error
    };
    if tree.root_node().has_error() {
        bail!(
            "edit introduces a syntax error in `{file}` — nothing was written; \
             fix the code and try again (use read to see the current body)"
        );
    }
    Ok(())
}

/// Maximum number of impact entries in a receipt.
const IMPACT_LIMIT: usize = 25;
const IMPACT_DEPTH: u32 = 3;
const SAVE_EVERY: std::time::Duration = std::time::Duration::from_secs(30);
/// The null device, used to give git an empty global config and hooks path.
#[cfg(windows)]
const NULL_DEVICE: &str = "NUL";
#[cfg(not(windows))]
const NULL_DEVICE: &str = "/dev/null";
#[cfg(windows)]
const HOOKS_OFF: &str = "core.hooksPath=NUL";
#[cfg(not(windows))]
const HOOKS_OFF: &str = "core.hooksPath=/dev/null";
/// Time limit for one grep call.
const GREP_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

pub struct Mask {
    pub index: Index,
    root: PathBuf,
    /// Every write goes through a transaction recorded here (see `txn`).
    journal: crate::txn::Journal,
    /// Refuse every write tool.
    read_only: bool,
    /// Compute writes but do not apply them; the diff is kept in `last_diff`.
    dry_run: bool,
    last_diff: Option<String>,
    /// Whether `recover_once` has run.
    recovered: bool,
    /// Unsaved snapshot changes. The snapshot is written at most every
    /// `SAVE_EVERY`, and on drop.
    dirty: bool,
    last_save: std::time::Instant,
    /// BM25 index, rebuilt on the next search after the index's root digest changes.
    search_index: Option<SearchIndex>,
}

// ---------------------------------------------------------------------------
// Result types returned by the operations
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct NodeView {
    pub id: String,
    pub kind: String,
    pub file: String,
    pub lines: String,
    pub content_hash: String,
    pub body: String,
    /// For containers (dirs, parsed files): their children, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<OutlineEntry>,
}

/// One entry of an outline: a child of a dir or file box.
#[derive(Debug, Serialize, Clone)]
pub struct OutlineEntry {
    pub id: String,
    pub kind: String,
    pub lines: String,
    pub signature: String,
    /// Nested members (a class's methods), for file outlines.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<OutlineEntry>,
}

#[derive(Debug, Serialize)]
pub struct Outline {
    pub id: String,
    pub kind: String,
    pub lang: String,
    pub signature: String,
    pub children: Vec<OutlineEntry>,
}

/// A dir in the `map` output: its subdirs and files; each file lists its
/// top-level symbols in file order.
#[derive(Debug, Serialize)]
pub struct MapDir {
    pub dir: String,
    /// Set when the dir is below the requested depth (a file/subdir count) or
    /// has more than `MAP_FILES_PER_DIR` files (a note that the list is cut).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub dirs: Vec<MapDir>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<MapFile>,
}

#[derive(Debug, Serialize)]
pub struct MapFile {
    pub file: String,
    pub lang: String,
    /// Top-level symbols as `kind:name`, capped at `MAP_SYMBOLS_PER_FILE`
    /// (a trailing `+N more` says how many were cut). The heading and loose
    /// regions are not listed — `outline` shows a file in full.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub contains: Vec<String>,
}

/// Caps on how much `map` lists: symbols named per file and files listed per dir.
const MAP_SYMBOLS_PER_FILE: usize = 10;
const MAP_FILES_PER_DIR: usize = 60;
/// Cap on unresolved same-named calls listed by `changes`.
const POSSIBLE_SITES_MAX: usize = 25;

#[derive(Debug, Serialize)]
pub struct ChangedNode {
    pub id: String,
    pub signature: String,
    /// A hunk touches the declaration line.
    pub signature_changed: bool,
    /// Methods that override this one, as `id  signature`.
    pub overridden_by: Vec<String>,
}

/// One resolved call, with its call expression.
#[derive(Debug, Serialize, Clone)]
pub struct CallSite {
    pub caller: String,
    pub file: String,
    pub line: u32,
    pub text: String,
    /// What the receiver of `x.f()` is, when an import binds it: the import
    /// line and the file it leads to.
    pub receiver: Option<String>,
    /// The call itself from the callee name through its closing parenthesis,
    /// comments removed; what the signature check reads.
    #[serde(skip)]
    pub call: String,
    /// The receiver as written (`obj` in `obj.f()`), when simple.
    #[serde(skip)]
    pub recv: Option<String>,
    /// For Python targets, set when checked against the current signature:
    /// `None` = not checked, `Some(None)` = the call matches,
    /// `Some(Some(reason))` = the call raises TypeError.
    pub breaks: Option<Option<String>>,
}

#[derive(Debug, Serialize)]
pub struct Changes {
    pub changed: Vec<ChangedNode>,
    /// Every resolved call into a changed symbol, with its call expression.
    pub sites: Vec<CallSite>,
    /// Callers of the changed symbols (not themselves changed), shortest hop first.
    pub affected: Vec<ImpactHit>,
    /// Calls with the same name as a signature-changed symbol whose target
    /// could not be resolved (dynamic dispatch, untyped receivers), checked
    /// against the new signature; at most `POSSIBLE_SITES_MAX`.
    pub possible: Vec<CallSite>,
    pub possible_total: usize,
    /// Places where a signature-changed symbol is used as a value (stored,
    /// passed, wrapped) rather than called; calls made through them are not
    /// checked.
    pub references: Vec<CallSite>,
}

#[derive(Debug, Serialize)]
pub struct GrepHit {
    /// The node that owns the matching line.
    pub id: String,
    pub line: u32,
    pub text: String,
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
    /// The node's new content hash (absent if the id no longer exists).
    pub new_hash: Option<String>,
    /// True when the edit changed the definition's name — the old id is gone.
    pub id_changed: bool,
    /// Ids now rooted where the old symbol was, when `id_changed`.
    pub new_ids: Vec<String>,
    /// Callers that may be affected, shortest depth first.
    pub impact: Vec<ImpactHit>,
    /// Call sites that no longer match a signature this edit changed
    /// (Python), checked after the edit was written.
    pub broken: Vec<CallSite>,
    /// Where a signature-changed symbol is used as a value; calls through
    /// these are not checked.
    pub references: Vec<CallSite>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct RenameReceipt {
    pub ok: bool,
    pub new_id: Option<String>,
    pub rewritten_sites: usize,
    /// Every rewritten site as `file:line`.
    pub sites: Vec<String>,
    /// Whole-word mentions of the old name still in the repo after the
    /// rename (strings, comments, unrelated same-named code), first 10 as
    /// `id L<line> text`. Empty when none remain.
    pub remaining: Vec<String>,
    pub remaining_total: usize,
    pub files_changed: Vec<String>,
    pub warnings: Vec<String>,
}

// ---------------------------------------------------------------------------

impl Drop for Mask {
    fn drop(&mut self) {
        self.save_now();
    }
}

impl Mask {
    pub fn open(root: &Path) -> Result<Mask> {
        let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        // Load the snapshot and reconcile it with disk; if it cannot be
        // loaded, build the index from scratch.
        let index = match Index::load(&root) {
            Some(mut cached) => {
                cached.refresh(&root)?;
                cached
            }
            None => {
                let built = Index::build(&root)?;
                if let Err(e) = built.save(&root) {
                    eprintln!("codeline: could not write snapshot: {e}");
                }
                built
            }
        };
        // Recovery of an interrupted edit runs before the first write, not
        // here, so a read-only server never changes anything.
        // Nothing is created on disk until the first write.
        let journal = crate::txn::Journal::open(&root, false);
        Ok(Mask {
            index,
            root,
            journal,
            read_only: false,
            dry_run: false,
            last_diff: None,
            recovered: false,
            dirty: false,
            last_save: std::time::Instant::now(),
            search_index: None,
        })
    }

    /// Called after a mutation: marks the snapshot dirty, saving it if
    /// `SAVE_EVERY` has elapsed. A stale snapshot is reconciled by `refresh`
    /// on the next start.
    fn persist(&mut self) {
        self.dirty = true;
        if self.last_save.elapsed() >= SAVE_EVERY {
            self.save_now();
        }
    }

    /// Write the snapshot if anything changed since the last save. Failure is
    /// logged, not fatal.
    pub fn save_now(&mut self) {
        if !self.dirty {
            return;
        }
        if let Err(e) = self.index.save(&self.root) {
            eprintln!("codeline: could not write snapshot: {e}");
        }
        self.dirty = false;
        self.last_save = std::time::Instant::now();
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Re-index files changed on disk since the last sync. Returns the counts
    /// reported by `Index::refresh`.
    pub fn sync(&mut self) -> Result<(usize, usize)> {
        // A writable mask first finishes off an interrupted transaction, so
        // every edit is computed from the recovered files.
        if !self.read_only {
            self.recover_once()?;
        }
        self.index.refresh(&self.root)
    }

    /// Is there a transaction that `undo()` could revert?
    pub fn undo_available(&self) -> bool {
        self.journal.entries().iter().any(|e| e.state == "done" && !e.label.starts_with("undo"))
    }

    /// In read-only mode every write tool fails.
    pub fn set_read_only(&mut self, on: bool) {
        self.read_only = on;
    }

    /// Records later edits under `session` and scopes undo to it (one
    /// session per MCP client).
    pub fn set_session(&mut self, session: &str) {
        self.journal.set_session(session);
    }

    /// Restores files left changed by an interrupted transaction (see
    /// `txn::Journal::recover`). Runs once, before the first write.
    fn recover_once(&mut self) -> Result<()> {
        if self.recovered {
            return Ok(());
        }
        self.recovered = true;
        let restored = self.journal.recover();
        if !restored.is_empty() {
            eprintln!("codeline: restored files from an interrupted edit: {}", restored.join(", "));
            self.index.refresh(&self.root)?;
        }
        Ok(())
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    /// In dry-run mode write tools compute their change and return a receipt
    /// without writing; the unified diff is available from `take_diff`.
    pub fn set_dry_run(&mut self, on: bool) {
        self.dry_run = on;
    }

    /// The diff produced by the last dry-run write, if any.
    pub fn take_diff(&mut self) -> Option<String> {
        self.last_diff.take()
    }

    /// Recent transactions, newest first: (seq, unix time, label, state, files).
    pub fn history(&self, limit: usize) -> Vec<(u64, u64, String, String, Vec<String>)> {
        let mut out: Vec<_> = self
            .journal
            .entries()
            .into_iter()
            .map(|e| (e.seq, e.time, e.label, e.state, e.files.into_iter().map(|f| f.file).collect()))
            .collect();
        out.reverse();
        out.truncate(limit);
        out
    }

    /// The single write path: applies `changes` as one transaction (or, in
    /// dry-run mode, records their diff) and re-indexes the touched files.
    /// Returns true for a dry run, where nothing was written.
    fn apply(&mut self, label: &str, changes: Vec<crate::txn::Change>) -> Result<bool> {
        if self.read_only {
            bail!("this server is read-only — write tools are disabled");
        }
        if !self.dry_run {
            self.journal.ensure();
            if let Some(why) = &self.journal.disabled {
                bail!("edits are disabled: {why} — fix that and retry; nothing was written");
            }
            self.recover_once()?;
        }
        if self.dry_run {
            let diff: String = changes
                .iter()
                .map(|c| crate::txn::unified_diff(&c.file, c.before.as_deref(), c.after.as_deref()))
                .collect();
            self.last_diff = Some(diff);
            return Ok(true);
        }
        if let Err(e) = crate::txn::commit(&self.journal, label, &changes) {
            // A failed rollback leaves a pending entry: recover it next time.
            self.recovered = false;
            return Err(e);
        }
        // The files are written: from here on nothing may turn this into an
        // error, or the caller would believe a committed edit failed.
        let updated: Vec<String> = changes.iter().filter(|c| c.after.is_some()).map(|c| c.file.clone()).collect();
        let deleted: Vec<String> = changes.iter().filter(|c| c.after.is_none()).map(|c| c.file.clone()).collect();
        if let Err(e) = self.index.update(&self.root, &updated, &deleted) {
            eprintln!("codeline: re-indexing after a committed edit failed ({e}); doing a full refresh");
            if let Err(e) = self.index.refresh(&self.root) {
                eprintln!("codeline: refresh failed too ({e}); the next call will retry");
            }
        }
        self.persist();
        Ok(false)
    }

    /// The receipt a dry run returns: nothing changed.
    fn dry_receipt(&self, symbol: &str) -> EditReceipt {
        EditReceipt {
            ok: true,
            symbol: symbol.to_string(),
            new_hash: None,
            id_changed: false,
            new_ids: Vec::new(),
            impact: Vec::new(),
            broken: Vec::new(),
            references: Vec::new(),
            warnings: vec!["dry run — nothing was written".into()],
        }
    }

    // -- reading ------------------------------------------------------------

    pub fn read(&mut self, id: &str) -> Result<NodeView> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        let node = self.node(id)?.clone();
        let children = if is_container_box(&node) { self.children_of(&node.id, true) } else { Vec::new() };
        Ok(NodeView {
            id: node.id.clone(),
            kind: format!("{:?}", node.kind),
            file: node.file.clone(),
            lines: format!("{}-{}", node.span.start_line + 1, node.span.end_line + 1),
            content_hash: hex(&node.content_hash),
            body: node.body.clone(),
            children,
        })
    }

    /// Line-based text search over indexed files. Each hit names the innermost
    /// node that owns the line. `pattern` is a regex, or a literal if it does
    /// not compile; `path` restricts to ids under a prefix; vendored files are
    /// skipped. Returns up to `limit` hits and the total match count.
    pub fn grep(&mut self, pattern: &str, path: Option<&str>, limit: usize) -> Result<(Vec<GrepHit>, usize)> {
        self.sync()?;
        // Bounded compile size; an invalid pattern is searched as a literal,
        // but a pattern too large to compile is refused rather than silently
        // replaced.
        let build = |p: &str| regex::RegexBuilder::new(p).size_limit(1 << 20).dfa_size_limit(1 << 20).build();
        let re = match build(pattern) {
            Ok(re) => re,
            Err(regex::Error::CompiledTooBig(_)) => bail!("pattern is too complex — simplify it"),
            Err(_) => build(&regex::escape(pattern)).map_err(|e| anyhow!("bad pattern: {e}"))?,
        };
        let started = std::time::Instant::now();
        let vendored = self.vendored_files();
        let g = &self.index.graph;
        let mut files: Vec<&Node> = g
            .nodes()
            .filter(|n| n.kind == SymbolKind::File && n.lang != crate::lang::OPAQUE_LANG)
            .filter(|n| !vendored.contains(&n.id))
            .filter(|n| path.map_or(true, |p| n.id.starts_with(p.trim_start_matches("./"))))
            .collect();
        files.sort_by(|a, b| a.id.cmp(&b.id));
        // Candidate owner nodes per file; the smallest enclosing span wins below.
        let mut by_file: std::collections::HashMap<&str, Vec<&Node>> = Default::default();
        for n in g.nodes().filter(|n| !n.kind.is_skeleton()) {
            by_file.entry(n.file.as_str()).or_default().push(n);
        }
        let mut hits = Vec::new();
        let mut total = 0usize;
        for f in files {
            if started.elapsed() > GREP_BUDGET {
                bail!("grep stopped after {}s — narrow the pattern or pass a path", GREP_BUDGET.as_secs());
            }
            let Ok(bytes) = self.read_file(&f.id) else { continue };
            let text = String::from_utf8_lossy(&bytes);
            let owners = by_file.get(f.id.as_str()).map(Vec::as_slice).unwrap_or(&[]);
            let mut offset = 0usize;
            for (i, line) in text.split_inclusive('\n').enumerate() {
                if re.is_match(line) {
                    total += 1;
                    if hits.len() < limit {
                        let at = offset + line.len() - line.trim_start().len();
                        let owner = owners
                            .iter()
                            .filter(|n| n.span.start_byte <= at && at < n.span.end_byte.max(n.span.start_byte + 1))
                            .min_by_key(|n| n.span.end_byte - n.span.start_byte)
                            .map_or(f.id.clone(), |n| n.id.clone());
                        let shown: String = line.trim().chars().take(160).collect();
                        hits.push(GrepHit { id: owner, line: i as u32 + 1, text: shown });
                    }
                }
                offset += line.len();
            }
        }
        Ok((hits, total))
    }

    /// Id of the innermost editable node containing the single occurrence of
    /// `old` in `file`. Errors if `old` is missing or occurs more than once.
    pub fn owner_of_text(&mut self, file: &str, old: &str) -> Result<String> {
        self.sync()?;
        let file = file.trim().trim_start_matches("./");
        if old.is_empty() {
            bail!("`old` is empty");
        }
        // Only files the index knows: ignored, hidden and unindexed files are
        // neither readable nor probeable through error messages.
        match self.index.graph.node(file) {
            Some(n) if n.kind == SymbolKind::File && n.lang != crate::lang::OPAQUE_LANG => {}
            _ => bail!("`{file}` is not an indexed text file — use map or search to find files"),
        }
        let bytes = self.read_file(file)?;
        let text = String::from_utf8_lossy(&bytes).into_owned();
        // Match `old` with the file's own line endings, so offsets are byte
        // offsets into the file.
        let old_n = if text.contains("\r\n") && !old.contains('\r') { old.replace('\n', "\r\n") } else { old.to_string() };
        let hits: Vec<usize> = text.match_indices(old_n.as_str()).map(|(i, _)| i).collect();
        let at = match hits.as_slice() {
            [one] => *one,
            [] => {
                let trimmed = old_n.trim();
                match text.match_indices(trimmed).map(|(i, _)| i).collect::<Vec<_>>().as_slice() {
                    [one] if !trimmed.is_empty() => *one,
                    _ => bail!("`old` text not found in `{file}` — grep for it first"),
                }
            }
            many => bail!("`old` text occurs {} times in `{file}` — include more surrounding text", many.len()),
        };
        let g = &self.index.graph;
        g.nodes()
            .filter(|n| n.file == file && !n.kind.is_skeleton())
            .filter(|n| n.span.start_byte <= at && at < n.span.end_byte)
            .min_by_key(|n| n.span.end_byte - n.span.start_byte)
            .map(|n| n.id.clone())
            .or_else(|| g.node(file).filter(|n| !is_container_box(n)).map(|n| n.id.clone()))
            .ok_or_else(|| anyhow!("no editable node owns that text in `{file}`"))
    }

    /// Maps `git diff` against `base` (default: `HEAD`, so staged and unstaged changes) onto the graph:
    /// the innermost node each hunk touches, whether the hunk covers its
    /// declaration line, the call sites into changed symbols, and callers up
    /// to `depth` hops away.
    pub fn changes(&mut self, base: Option<&str>, depth: u32) -> Result<Changes> {
        self.sync()?;
        let explicit = base.map(str::trim).filter(|b| !b.is_empty());
        if explicit.map_or(false, |b| b.starts_with('-') || b.contains(':') || b.contains("..") || b.chars().any(char::is_whitespace)) {
            bail!("base must be a single git commit-ish such as HEAD~1 or a branch name");
        }
        let diff = |rev: Option<&str>| {
            let mut cmd = std::process::Command::new("git");
            // Repository config is not trusted: no hooks, fsmonitor, external
            // diff, textconv or pager, and no system/global config.
            cmd.current_dir(&self.root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", NULL_DEVICE)
                .env("GIT_TERMINAL_PROMPT", "0")
                .args([
                    "-c", "core.fsmonitor=false",
                    "-c", HOOKS_OFF,
                    "-c", "diff.external=",
                    "-c", "core.pager=cat",
                    "--no-pager",
                    "diff", "-U0", "--no-color", "--no-ext-diff", "--no-textconv",
                ]);
            if let Some(r) = rev {
                cmd.arg(r);
            }
            cmd.arg("--");
            cmd.output()
        };
        // Default base is HEAD (staged + unstaged changes); a repository with
        // no commits yet has no HEAD, so fall back to the working-tree diff.
        let mut out = diff(Some(explicit.unwrap_or("HEAD"))).map_err(|e| anyhow!("git diff failed: {e}"))?;
        if !out.status.success() && explicit.is_none() {
            out = diff(None).map_err(|e| anyhow!("git diff failed: {e}"))?;
        }
        if !out.status.success() {
            bail!("git diff failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
        let diff = String::from_utf8_lossy(&out.stdout);
        // (file, first new line (1-based), count)
        let mut hunks: Vec<(String, u32, u32)> = Vec::new();
        let mut file = String::new();
        for line in diff.lines() {
            if let Some(f) = line.strip_prefix("+++ b/") {
                file = f.to_string();
            } else if line.starts_with("+++ ") {
                file.clear(); // deleted file
            } else if let Some(rest) = line.strip_prefix("@@ ") {
                if file.is_empty() {
                    continue;
                }
                let new = rest.split_whitespace().find(|p| p.starts_with('+')).unwrap_or("+0");
                let mut it = new[1..].split(',');
                let start: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0);
                let count: u32 = it.next().and_then(|x| x.parse().ok()).unwrap_or(1);
                hunks.push((file.clone(), start.max(1), count));
            }
        }
        let g = &self.index.graph;
        let mut changed: Vec<ChangedNode> = Vec::new();
        for (f, start, count) in &hunks {
            // 0-based line range the hunk occupies (a pure deletion touches the line it sits on).
            let lo = start - 1;
            let hi = lo + count.saturating_sub(1);
            let owner = g
                .nodes()
                .filter(|n| n.file == *f && n.kind.is_symbol())
                .filter(|n| n.span.start_line <= hi && lo <= n.span.end_line)
                .min_by_key(|n| n.span.end_byte - n.span.start_byte)
                .or_else(|| {
                    g.nodes()
                        .filter(|n| n.file == *f && !n.kind.is_skeleton())
                        .filter(|n| n.span.start_line <= hi && lo <= n.span.end_line)
                        .min_by_key(|n| n.span.end_byte - n.span.start_byte)
                })
                .or_else(|| g.node(f));
            let Some(n) = owner else { continue };
            let decl_line = {
                let pre = n.body.get(..n.decl_byte.saturating_sub(n.span.start_byte)).unwrap_or("");
                n.span.start_line + pre.matches('\n').count() as u32
            };
            // The declaration spans from its first line through the end of
            // the parameter list, which may cover several lines.
            let decl_end = {
                let from = n.decl_byte.saturating_sub(n.span.start_byte).min(n.body.len());
                let rest = &n.body[from..];
                let len = rest.find(|c| c == ':' || c == '{').map_or(0, |i| {
                    crate::arity::param_text(rest, &n.name).map_or(i, |_| {
                        rest.find('(').and_then(|o| close_paren(rest, o)).unwrap_or(i)
                    })
                });
                decl_line + rest[..len.min(rest.len())].matches('\n').count() as u32
            };
            let sig = n.kind.is_symbol() && lo <= decl_end && decl_line <= hi.max(lo);
            match changed.iter_mut().find(|c| c.id == n.id) {
                Some(c) => c.signature_changed |= sig,
                None => changed.push(ChangedNode {
                    id: n.id.clone(),
                    signature: n.signature.clone(),
                    signature_changed: sig,
                    overridden_by: g
                        .in_edges(&n.id)
                        .into_iter()
                        .filter(|e| e.kind == EdgeKind::Overrides)
                        .filter_map(|e| g.node(&e.from))
                        .map(|o| format!("{}  {}", o.id, o.signature))
                        .collect(),
                }),
            }
        }
        let ids: std::collections::HashSet<&str> = changed.iter().map(|c| c.id.as_str()).collect();
        let mut affected: Vec<ImpactHit> = Vec::new();
        for c in &changed {
            for h in g.impact(&c.id, depth) {
                if ids.contains(h.id.as_str()) {
                    continue;
                }
                match affected.iter_mut().find(|a| a.id == h.id) {
                    Some(a) => a.depth = a.depth.min(h.depth),
                    None => affected.push(h),
                }
            }
        }
        affected.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.id.cmp(&b.id)));
        let mut sites = Vec::new();
        for c in &changed {
            if self.index.graph.node(&c.id).map_or(false, |n| n.kind.is_symbol()) {
                let mut found: Vec<CallSite> =
                    self.call_sites(&c.id).into_iter().filter(|s| !ids.contains(s.caller.as_str())).collect();
                if c.signature_changed {
                    self.check_sites(&c.id, &mut found);
                }
                sites.extend(found);
            }
        }
        let mut possible = Vec::new();
        let mut possible_total = 0;
        for c in changed.iter().filter(|c| c.signature_changed) {
            let found = self.possible_sites(&c.id);
            possible_total += found.len();
            let mut found: Vec<CallSite> = found.into_iter().take(POSSIBLE_SITES_MAX).collect();
            self.check_sites(&c.id, &mut found);
            possible.extend(found);
        }
        let mut references = Vec::new();
        for c in changed.iter().filter(|c| c.signature_changed) {
            references.extend(self.value_references(&c.id));
        }
        Ok(Changes { changed, sites, affected, possible, possible_total, references })
    }

    /// The shortest chain from `from` to `to` following Calls and Overrides
    /// edges, as ids in order, each paired with the call site from the
    /// previous id (`None` for the first, or when no call site is found).
    pub fn path(&mut self, from: &str, to: &str) -> Result<Vec<(String, Option<CallSite>)>> {
        let chain = self.path_ids(from, to)?;
        let mut out = Vec::new();
        for (i, id) in chain.iter().enumerate() {
            let site = if i == 0 {
                None
            } else {
                self.call_sites(id).into_iter().find(|s| s.caller == chain[i - 1])
            };
            out.push((id.clone(), site));
        }
        Ok(out)
    }

    /// Every resolved call into `target`, as caller, line and call expression.
    pub fn call_sites(&self, target: &str) -> Vec<CallSite> {
        let g = &self.index.graph;
        let mut out = Vec::new();
        let mut cache: std::collections::HashMap<String, Vec<u8>> = Default::default();
        for (file, at, recv) in self.index.call_refs_of(target) {
            let bytes = cache
                .entry(file.clone())
                .or_insert_with(|| self.read_file(&file).unwrap_or_default());
            if at >= bytes.len() {
                continue;
            }
            let Some(caller) = g
                .nodes()
                .filter(|n| n.file == file && !n.kind.is_skeleton())
                .filter(|n| n.span.start_byte <= at && at < n.span.end_byte)
                .min_by_key(|n| n.span.end_byte - n.span.start_byte)
            else {
                continue;
            };
            let line = bytes[..at].iter().filter(|&&b| b == b'\n').count() as u32 + 1;
            let raw_recv = recv.clone();
            let receiver = recv
                .filter(|r| !matches!(r.as_str(), "self" | "this" | "cls" | "super"))
                .and_then(|r| import_binding(bytes, &r).map(|(n, l)| (r, n, l)))
                .and_then(|(r, n, l)| {
                    let to = &g.node(target)?.file;
                    Some(format!("`{r}` is bound by the import at L{n} `{l}` → {to}"))
                });
            out.push(CallSite {
                caller: caller.id.clone(),
                file: file.clone(),
                line,
                text: call_expression(bytes, at),
                receiver,
                call: call_text(bytes, at),
                recv: raw_recv,
                breaks: None,
            });
        }
        out.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        out
    }

    /// Checks each call site against `target`'s current signature (Python
    /// only; other languages are left unchecked).
    pub fn check_sites(&self, target: &str, sites: &mut [CallSite]) {
        let Some(n) = self.index.graph.node(target) else { return };
        if n.lang != "python" || !n.kind.is_callable() {
            return;
        }
        let is_method = n.kind == crate::types::SymbolKind::Method;
        let is_static = crate::arity::is_staticmethod(&n.body);
        let is_class = crate::arity::is_classmethod(&n.body);
        let g = &self.index.graph;
        let is_class_name = |r: &str| g.nodes().any(|c| c.name == r && c.kind == SymbolKind::Class);
        for site in sites.iter_mut() {
            // The receiver as written: from the resolved call, else the text
            // just before `.name(` in the call (unresolved calls).
            let recv = site.recv.clone().or_else(|| {
                let at = site.call.find(&format!(".{}", n.name))?;
                let r: String = site.call[..at]
                    .chars()
                    .rev()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                Some(if site.call[..at].ends_with(')') { "?".into() } else { r })
            });
            // Methods get their first argument implicitly unless they are
            // static, or an instance method called on the class itself.
            let bound = if !is_method || is_static {
                Some(false)
            } else if is_class {
                Some(true)
            } else {
                match recv.as_deref() {
                    Some("self" | "this" | "cls" | "super") => Some(true),
                    Some(r) if is_class_name(r.rsplit('.').next().unwrap_or(r)) => Some(false),
                    Some(r) if !r.is_empty() => Some(true),
                    _ => None,
                }
            };
            let Some(bound) = bound else {
                site.breaks = None;
                continue;
            };
            let call = if site.call.is_empty() { &site.text } else { &site.call };
            site.breaks = crate::arity::check_python(&n.body, &n.name, bound, call).map(|v| match v {
                crate::arity::Verdict::Ok => None,
                crate::arity::Verdict::Breaks(r) => Some(r),
            });
        }
    }

    /// Calls named like `target` whose target the graph could not resolve
    /// (vendored files excluded), as call sites without a verdict.
    fn possible_sites(&self, target: &str) -> Vec<CallSite> {
        let g = &self.index.graph;
        let Some(name) = g.node(target).map(|n| n.name.clone()) else { return Vec::new() };
        let vendored = self.vendored_files();
        let mut cache: std::collections::HashMap<String, Vec<u8>> = Default::default();
        let mut out = Vec::new();
        for (file, at) in self.index.unresolved_calls_named(&name) {
            if vendored.contains(&file) {
                continue;
            }
            let bytes = cache.entry(file.clone()).or_insert_with(|| self.read_file(&file).unwrap_or_default());
            if at >= bytes.len() {
                continue;
            }
            let Some(caller) = g
                .nodes()
                .filter(|n| n.file == file && !n.kind.is_skeleton() && n.span.start_byte <= at && at < n.span.end_byte)
                .min_by_key(|n| n.span.end_byte - n.span.start_byte)
            else {
                continue;
            };
            out.push(CallSite {
                caller: caller.id.clone(),
                file: file.clone(),
                line: bytes[..at].iter().filter(|&&b| b == b'\n').count() as u32 + 1,
                text: call_expression(bytes, at),
                receiver: None,
                call: call_text(bytes, at),
                recv: None,
                breaks: None,
            });
        }
        out.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        out
    }

    /// Places where `target` (a function or method) is named but not called:
    /// stored in a variable or attribute, passed as an argument, wrapped
    /// (`staticmethod(mod.f)`). Only occurrences that certainly refer to the
    /// target are reported: bare names in its own file or where an import
    /// binds the name, `mod.name` where an import binds `mod` to its module,
    /// and `self.name` / `cls.name` inside its own file. At most 20.
    pub fn value_references(&self, target: &str) -> Vec<CallSite> {
        let g = &self.index.graph;
        let Some(t) = g.node(target) else { return Vec::new() };
        if !t.kind.is_callable() {
            return Vec::new();
        }
        let name = t.name.clone();
        let file_name = t.file.rsplit('/').next().unwrap_or("");
        let stem = match file_name.split('.').next().unwrap_or("") {
            "__init__" | "index" | "mod" => t.file.rsplit('/').nth(1).unwrap_or("").to_string(),
            other => other.to_string(),
        };
        let is_method = t.kind == SymbolKind::Method;
        let vendored = self.vendored_files();
        let mut files: Vec<String> = g
            .nodes()
            .filter(|n| n.kind == SymbolKind::File && n.lang == t.lang && !vendored.contains(n.file.as_str()))
            .map(|n| n.file.clone())
            .collect();
        files.sort();
        let mut out = Vec::new();
        for file in files {
            let Ok(bytes) = self.read_file(&file) else { continue };
            let text = String::from_utf8_lossy(&bytes).into_owned();
            if !text.contains(name.as_str()) {
                continue;
            }
            let mut from = 0;
            while let Some(i) = text[from..].find(name.as_str()) {
                let at = from + i;
                from = at + name.len();
                let b = text.as_bytes();
                let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
                if (at > 0 && word(b[at - 1])) || b.get(from).map_or(false, |&c| word(c)) {
                    continue;
                }
                let line_start = text[..at].rfind('\n').map_or(0, |p| p + 1);
                let line_end = text[at..].find('\n').map_or(text.len(), |p| at + p);
                let line = &text[line_start..line_end];
                let trimmed = line.trim_start();
                let before = &text[line_start..at];
                if trimmed.starts_with('#') || trimmed.starts_with("//") || trimmed.starts_with("import ")
                    || trimmed.starts_with("from ") || trimmed.starts_with("use ")
                    || before.matches('"').count() % 2 == 1 || before.matches('\'').count() % 2 == 1
                {
                    continue;
                }
                let after = text[from..].trim_start();
                if after.starts_with('(') {
                    continue; // a call: reported as a call site
                }
                let decl = before.trim_end();
                if decl.ends_with("def") || decl.ends_with("class") || decl.ends_with("fn") || decl.ends_with("function") {
                    continue;
                }
                let certain = if let Some(recv_end) = before.strip_suffix('.') {
                    let recv: String = recv_end.chars().rev().take_while(|c| c.is_alphanumeric() || *c == '_').collect::<Vec<_>>().into_iter().rev().collect();
                    if matches!(recv.as_str(), "self" | "cls" | "this") {
                        is_method && file == t.file
                    } else {
                        !is_method && import_binding(&bytes, &recv).map_or(false, |(_, l)| names_module(&l, &stem))
                    }
                } else {
                    !is_method && (file == t.file || import_binding(&bytes, &name).map_or(false, |(_, l)| names_module(&l, &stem)))
                };
                if !certain {
                    continue;
                }
                let Some(owner) = g
                    .nodes()
                    .filter(|n| n.file == file && !n.kind.is_skeleton() && n.span.start_byte <= at && at < n.span.end_byte)
                    .min_by_key(|n| n.span.end_byte - n.span.start_byte)
                else {
                    continue;
                };
                out.push(CallSite {
                    caller: owner.id.clone(),
                    file: file.clone(),
                    line: text[..at].matches('\n').count() as u32 + 1,
                    text: line.trim().chars().take(200).collect(),
                    receiver: None,
                    call: String::new(),
                    recv: None,
                    breaks: None,
                });
                if out.len() >= 20 {
                    return out;
                }
            }
        }
        out
    }

    /// Call sites of `id` that its current signature breaks, when it differs
    /// from `old_signature`.
    fn broken_by_signature_change(&self, id: &str, old: &Node) -> Vec<CallSite> {
        match self.index.graph.node(id) {
            Some(n) if signature_changed(old, n) => {}
            _ => return Vec::new(),
        }
        let mut sites = self.call_sites(id);
        self.check_sites(id, &mut sites);
        sites.into_iter().filter(|s| matches!(s.breaks, Some(Some(_)))).collect()
    }

    fn path_ids(&mut self, from: &str, to: &str) -> Result<Vec<String>> {
        self.sync()?;
        let from = self.resolve(from)?;
        let to = self.resolve(to)?;
        let g = &self.index.graph;
        let mut prev: std::collections::HashMap<String, String> = Default::default();
        let mut queue = std::collections::VecDeque::from([from.clone()]);
        let mut seen: std::collections::HashSet<String> = [from.clone()].into();
        while let Some(cur) = queue.pop_front() {
            if cur == to {
                let mut chain = vec![to.clone()];
                let mut at = &to;
                while let Some(p) = prev.get(at) {
                    chain.push(p.clone());
                    at = p;
                }
                chain.reverse();
                return Ok(chain);
            }
            let mut next: Vec<&str> = g
                .out_edges(&cur)
                .into_iter()
                .filter(|e| matches!(e.kind, EdgeKind::Calls | EdgeKind::Overrides))
                .map(|e| e.to.as_str())
                .collect();
            next.sort();
            for n in next {
                if seen.insert(n.to_string()) {
                    prev.insert(n.to_string(), cur.clone());
                    queue.push_back(n.to_string());
                }
            }
        }
        bail!("no certain call path from `{from}` to `{to}` (calls the graph could not resolve are not followed)")
    }

    /// Several exact find-and-replace edits, across any files, applied as
    /// one transaction: all are validated (each `old` occurs exactly once in
    /// its node, no overlaps, every touched file still parses) before any
    /// file is written; one undo reverts them all.
    pub fn edit_many(&mut self, edits: &[(String, String, String)]) -> Result<EditReceipt> {
        self.sync()?;
        let mut by_file: std::collections::BTreeMap<String, Vec<(usize, usize, String)>> = Default::default();
        let mut touched_ids = Vec::new();
        let mut old_sigs: Vec<(String, Node)> = Vec::new();
        for (sym, old, new) in edits {
            let id = self.resolve(sym)?;
            let node = self.node(&id)?.clone();
            self.ensure_editable(&node)?;
            if old.is_empty() {
                bail!("`old` is empty for `{id}`");
            }
            let (old, new) = match_line_endings(&node.body, old, new);
            let at = match node.body.match_indices(old.as_str()).map(|(i, _)| i).collect::<Vec<_>>().as_slice() {
                [one] => *one,
                [] => bail!("`old` text not found in `{id}`.{}", near_matches(&node, &old)),
                many => bail!("`old` text occurs {} times in `{id}` — include more surrounding text", many.len()),
            };
            let start = node.span.start_byte + at;
            by_file.entry(node.file.clone()).or_default().push((start, start + old.len(), new.clone()));
            old_sigs.push((id.clone(), node.clone()));
            touched_ids.push(id);
        }
        let mut new_contents = Vec::new();
        for (file, mut spans) in by_file {
            spans.sort_by(|a, b| b.0.cmp(&a.0));
            for w in spans.windows(2) {
                if w[1].1 > w[0].0 {
                    bail!("two edits overlap in `{file}`");
                }
            }
            let mut bytes = self.read_file(&file)?;
            let original = bytes.clone();
            for tid in &touched_ids {
                let n = self.node(tid)?.clone();
                if n.file == file {
                    self.verify_on_disk(&n, &bytes)?;
                }
            }
            for (s, e, new) in spans {
                if e > bytes.len() {
                    bail!("index out of sync with disk for `{file}` — run refresh and retry");
                }
                bytes.splice(s..e, new.bytes());
            }
            check_syntax(&file, &bytes)?;
            new_contents.push((file, original, bytes));
        }
        let files: Vec<String> = new_contents.iter().map(|(f, _, _)| f.clone()).collect();
        let changes = new_contents
            .into_iter()
            .map(|(file, before, after)| crate::txn::Change { file, before: Some(before), after: Some(after) })
            .collect();
        if self.apply(&format!("edit {}", touched_ids.join(", ")), changes)? {
            return Ok(self.dry_receipt(&format!("{} edits in {} files", edits.len(), files.len())));
        }

        let mut impact: Vec<ImpactHit> = Vec::new();
        let mut warnings = Vec::new();
        let mut new_ids = Vec::new();
        for id in &touched_ids {
            if self.index.graph.node(id).is_some() {
                for h in self.index.graph.impact(id, IMPACT_DEPTH) {
                    if !impact.iter().any(|x| x.id == h.id) && !touched_ids.contains(&h.id) {
                        impact.push(h);
                    }
                }
                new_ids.push(id.clone());
            } else {
                warnings.push(format!("`{id}` no longer exists under that id (its name changed)"));
            }
        }
        impact.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.id.cmp(&b.id)));
        new_ids.dedup();
        let mut broken = Vec::new();
        for (id, before) in &old_sigs {
            broken.extend(self.broken_by_signature_change(id, before));
        }
        broken.dedup_by(|a, b| a.file == b.file && a.line == b.line);
        Ok(EditReceipt {
            ok: true,
            symbol: format!("{} edits in {} files", edits.len(), files.len()),
            new_hash: None,
            id_changed: false,
            new_ids,
            impact: truncate_impact(impact),
            references: {
                let mut refs = Vec::new();
                for (id, before) in &old_sigs {
                    if self.index.graph.node(id).map_or(false, |n| signature_changed(before, n)) {
                        refs.extend(self.value_references(id));
                    }
                }
                refs
            },
            broken,
            warnings,
        })
    }

    /// Unresolved calls anywhere in the repo (excluding vendored files) whose
    /// callee name matches `id`'s name, as `(owning node id, line)`.
    pub fn unconfirmed_callers(&mut self, id: &str) -> Result<Vec<(String, u32)>> {
        let resolved = self.resolve(id)?;
        let name = self.node(&resolved)?.name.clone();
        let vendored = self.vendored_files();
        let g = &self.index.graph;
        let mut out = Vec::new();
        for (file, byte) in self.index.unresolved_calls_named(&name) {
            if vendored.contains(&file) {
                continue;
            }
            let owner = g
                .nodes()
                .filter(|n| n.file == file && !n.kind.is_skeleton() && n.span.contains_byte(byte))
                .min_by_key(|n| n.span.end_byte - n.span.start_byte);
            if let Some(o) = owner {
                let line = o.span.start_line + 1 + o.body.as_bytes()[..byte.saturating_sub(o.span.start_byte).min(o.body.len())]
                    .iter().filter(|&&c| c == b'\n').count() as u32;
                out.push((o.id.clone(), line));
            }
        }
        Ok(out)
    }

    /// Read several nodes in one call.
    pub fn read_many(&mut self, ids: &[String]) -> Result<Vec<NodeView>> {
        ids.iter().map(|id| self.read(id)).collect()
    }

    /// Resolve what a caller typed to an exact id. Accepts an exact id, a dir
    /// without its trailing `/`, or a symbol name optionally qualified by its
    /// container(s), file stem or directory names: `name`, `Class.name`,
    /// `file_stem.name`. A unique match resolves; several are
    /// returned in the error (non-vendored matches are preferred over vendored).
    pub fn resolve(&self, q: &str) -> Result<String> {
        let q = q.trim();
        let g = &self.index.graph;
        if g.node(q).is_some() {
            return Ok(q.to_string());
        }
        if g.node(&format!("{q}/")).is_some() {
            return Ok(format!("{q}/"));
        }
        let parts: Vec<&str> = q
            .split(|c| c == '.' || c == '/' || c == '#' || c == ':')
            .filter(|p| !p.is_empty())
            .collect();
        let Some((&name, quals)) = parts.split_last() else {
            bail!("empty symbol");
        };
        let mut hits: Vec<&Node> = g
            .nodes()
            .filter(|n| n.kind.is_symbol() && n.name == name)
            .filter(|n| {
                if quals.is_empty() {
                    return true;
                }
                let chain = n.id.split_once('#').map_or("", |(_, c)| c);
                let mut names: Vec<&str> = chain
                    .split('/')
                    .map(|seg| seg.split_once(':').map_or(seg, |(_, nm)| nm))
                    .collect();
                names.pop(); // the symbol itself
                let stem = n.file.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("");
                quals.iter().all(|qq| {
                    names.contains(qq)
                        || *qq == stem
                        // a directory name on the path — whole segments only, so
                        // `Order` never matches `OrderExport.py`
                        || n.file.split('/').rev().skip(1).any(|seg| seg == *qq)
                })
            })
            .collect();
        if hits.len() > 1 {
            // `Class.method` names the method directly inside `Class`, not one
            // in a class nested inside it.
            if let Some(last) = quals.last() {
                let direct: Vec<&Node> = hits
                    .iter()
                    .copied()
                    .filter(|n| {
                        let chain = n.id.split_once('#').map_or("", |(_, c)| c);
                        let mut segs = chain.rsplit('/');
                        segs.next();
                        segs.next().map(|s| s.split_once(':').map_or(s, |(_, nm)| nm)) == Some(*last)
                    })
                    .collect();
                if !direct.is_empty() {
                    hits = direct;
                }
            }
        }
        if hits.len() > 1 {
            let vendored = self.vendored_files();
            let own: Vec<&Node> = hits.iter().copied().filter(|n| !vendored.contains(n.file.as_str())).collect();
            if !own.is_empty() {
                hits = own;
            }
        }
        hits.sort_by(|a, b| a.id.cmp(&b.id));
        match hits.as_slice() {
            [one] => Ok(one.id.clone()),
            [] => bail!("no node `{q}` — use search to find it"),
            many => {
                let list: Vec<&str> = many.iter().take(8).map(|n| n.id.as_str()).collect();
                bail!(
                    "`{q}` matches {} symbols — use one of these ids (or qualify the name):\n{}",
                    many.len(),
                    list.join("\n")
                )
            }
        }
    }

    /// Exact find-and-replace inside one node. `old` must occur exactly once
    /// in the node's current source; `expected_hash` is checked only if given.
    pub fn edit(&mut self, id: &str, old: &str, new: &str, expected_hash: Option<&str>) -> Result<EditReceipt> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let node = self.node(&resolved)?.clone();
        if let Some(h) = expected_hash {
            if !hash_matches(&node.content_hash, h) {
                bail!("stale hash for `{resolved}` — current source:\n{}", node.body);
            }
        }
        if old.is_empty() {
            bail!("`old` is empty — give the exact text to replace");
        }
        let (old, new) = match_line_endings(&node.body, old, new);
        match node.body.matches(old.as_str()).count() {
            1 => {}
            0 => bail!("`old` text not found in `{resolved}`.{}", near_matches(&node, &old)),
            n => bail!("`old` text occurs {n} times in `{resolved}` — include more surrounding text so it is unique"),
        }
        let new_body = node.body.replacen(old.as_str(), &new, 1);
        self.replace_body(&resolved, &new_body, &hex(&node.content_hash))
    }

    /// Files that are vendored or generated: under a vendor-style directory
    /// (`node_modules/`, `vendor/`, `third_party/`, `dist/`, `bundles/`, …)
    /// or minified (`.min.` in the name, or over 2000 bytes with an average
    /// line longer than 300 bytes). Excluded from search and grep.
    pub fn vendored_files(&self) -> std::collections::HashSet<String> {
        self.index
            .graph
            .nodes()
            .filter(|n| n.kind == SymbolKind::File && is_vendored(n))
            .map(|n| n.id.clone())
            .collect()
    }

    /// Outline of a file or dir: a file's heading, symbols and loose regions
    /// in file order (with class members nested), or a dir's entries.
    pub fn outline(&mut self, id: &str) -> Result<Outline> {
        self.sync()?;
        let id = id.trim();
        // Accept `src` for the dir `src/`.
        let key = if self.index.graph.node(id).is_none() && self.index.graph.node(&format!("{id}/")).is_some() {
            format!("{id}/")
        } else {
            id.to_string()
        };
        let node = self.node(&key)?.clone();
        if !node.kind.is_skeleton() {
            bail!("`{key}` is not a file or directory — use read or context for symbols");
        }
        Ok(Outline {
            id: node.id.clone(),
            kind: format!("{:?}", node.kind),
            lang: node.lang.to_string(),
            signature: node.signature.clone(),
            children: self.children_of(&node.id, true),
        })
    }

    /// The skeleton as an overview: dirs → files → top-level symbols, starting
    /// at `path` (repo root when `None`) and expanding `depth` dir levels.
    /// Dirs below `depth` are collapsed to file/subdir counts.
    pub fn map(&mut self, path: Option<&str>, depth: u32) -> Result<MapDir> {
        self.sync()?;
        let g = &self.index.graph;
        let start = path.map(str::trim).filter(|p| !p.is_empty() && *p != "." && *p != "/");
        if let Some(p) = start {
            let key = if p.ends_with('/') { p.to_string() } else { format!("{p}/") };
            let dir = self.node(&key)?;
            return Ok(self.map_dir(dir, depth));
        }
        let mut tops: Vec<&Node> = g
            .nodes()
            .filter(|n| n.kind.is_skeleton())
            .filter(|n| !g.in_edges(&n.id).iter().any(|e| e.kind == EdgeKind::Contains))
            .collect();
        tops.sort_by(|a, b| (a.kind != SymbolKind::Dir, &a.id).cmp(&(b.kind != SymbolKind::Dir, &b.id)));
        Ok(self.map_children(".".into(), tops, depth))
    }

    /// Ranked node search: substring matching on name, id and signature,
    /// combined with BM25 over split identifiers using reciprocal rank fusion.
    /// Exact name matches rank first; ties are broken by id.
    pub fn search(&mut self, query: &str, limit: usize) -> Result<Vec<SearchHit>> {
        self.sync()?;

        // Lane 1: name/id/signature substring ranking.
        let q = query.to_lowercase();
        let vendored = self.vendored_files();
        let mut lexical: Vec<(i32, &str)> = self
            .index
            .graph
            .nodes()
            .filter(|n| !hidden(n, &vendored))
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
        // Rebuilt only when the index's root digest changes.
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
        let graph = &self.index.graph;
        for (rank, (id, _)) in bm25
            .iter()
            .filter(|(id, _)| graph.node(id).map_or(false, |n| !hidden(n, &vendored)))
            .enumerate()
        {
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

    /// A node plus every node linked to it by an incoming or outgoing edge,
    /// labelled by relation.
    pub fn context(&mut self, id: &str) -> Result<ContextView> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        let node = self.node(id)?.clone();
        let mut related = Vec::new();
        let mut push = |other: &str, relation: &str| {
            let signature = self
                .index
                .graph
                .node(other)
                .map(|n| n.signature.clone())
                .unwrap_or_default();
            related.push(RelatedSymbol {
                id: other.to_string(),
                relation: relation.to_string(),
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
            push(&e.to, rel);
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
            push(&e.from, rel);
        }
        related.sort_by(|a, b| a.relation.cmp(&b.relation).then_with(|| a.id.cmp(&b.id)));
        // Two call sites to the same symbol are two edges but one relation.
        related.dedup_by(|a, b| a.id == b.id && a.relation == b.relation);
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
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        self.node(id)?; // errors if the node does not exist
        Ok(self.index.graph.impact(id, depth))
    }

    // -- writing ------------------------------------------------------------

    /// Replace a node's full source with `new_code`. `expected_hash` must
    /// match the node's current `content_hash` (full or 8+ hex-char prefix).
    pub fn replace_body(
        &mut self,
        id: &str,
        new_code: &str,
        expected_hash: &str,
    ) -> Result<EditReceipt> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        let node = self.node(id)?.clone();
        self.ensure_editable(&node)?;
        if !hash_matches(&node.content_hash, expected_hash) {
            bail!(
                "stale hash for `{id}` — the symbol changed since you read it. \
                 Re-read it; current body:\n{}",
                node.body
            );
        }
        let (start, end) = (node.span.start_byte, node.span.end_byte);
        let file = node.file.clone();
        let mut bytes = self.read_file(&file)?;
        self.verify_on_disk(&node, &bytes)?;
        let original = bytes.clone();
        let new_code = match_eol(&bytes, new_code);

        bytes.splice(start..end, new_code.bytes());
        check_syntax(&file, &bytes)?;

        let change = crate::txn::Change { file: file.clone(), before: Some(original), after: Some(bytes) };
        if self.apply(&format!("replace {id}"), vec![change])? {
            return Ok(self.dry_receipt(id));
        }

        self.receipt_for(id, &node)
    }

    /// Insert a new top-level symbol. `anchor` is `"end"` (default) or
    /// `"after:<symbol_id>"`. Creates the file if it doesn't exist.
    pub fn add_symbol(&mut self, file: &str, code: &str, anchor: &str) -> Result<EditReceipt> {
        self.sync()?;
        // Reject paths outside the repo, then normalize to the index id form
        // (`./src/a.py` → `src/a.py`).
        crate::txn::check_writable(&self.root, file)?;
        let normalized = file.trim().trim_start_matches("./").to_string();
        let file = normalized.as_str();
        let existing = self.read_file(file).ok();
        if existing.is_some() {
            // An existing file must be one the index knows and can edit.
            let file_node = self.node(file).map_err(|_| anyhow!("`{file}` is not an indexed file — add_symbol only writes files the mask indexes"))?.clone();
            if file_node.lang == crate::lang::OPAQUE_LANG {
                bail!("`{file}` is binary or too large to load — it can't be edited through the mask");
            }
        }
        let mut bytes = existing.clone().unwrap_or_default();

        let insert_at = match anchor.trim() {
            "" | "end" => bytes.len(),
            a => {
                let Some(target) = a.strip_prefix("after:") else {
                    bail!("anchor must be `end` or `after:<symbol id>`, not `{a}`");
                };
                let target = self.resolve(target)?;
                let n = self.node(&target)?.clone();
                if n.file != file {
                    bail!("anchor `{target}` lives in `{}`, not `{file}`", n.file);
                }
                let top_level = !target.split_once('#').map_or(false, |(_, path)| path.contains('/'));
                if !top_level || n.kind.is_skeleton() {
                    bail!("anchor `{target}` is not a top-level symbol — add_symbol inserts top-level code; use edit to add a member inside a class");
                }
                self.verify_on_disk(&n, &bytes)?;
                if n.span.end_byte > bytes.len() {
                    bail!("index out of sync with `{file}` — run refresh and retry; nothing was written");
                }
                n.span.end_byte
            }
        };

        let mut insert = String::new();
        if insert_at > 0 {
            insert.push_str("\n\n");
        }
        insert.push_str(code.trim_end());
        insert.push('\n');
        let insert = match_eol(&bytes, &insert);

        bytes.splice(insert_at..insert_at, insert.bytes());
        check_syntax(file, &bytes)?;

        let change = crate::txn::Change { file: file.to_string(), before: existing, after: Some(bytes) };
        if self.apply(&format!("add to {file}"), vec![change])? {
            return Ok(self.dry_receipt(file));
        }

        // Report the node(s) that materialized in the inserted region.
        let new_ids: Vec<String> = self
            .index
            .graph
            .nodes()
            .filter(|n| {
                n.file == file
                    && !n.kind.is_skeleton()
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
            broken: Vec::new(),
            references: Vec::new(),
            warnings: Vec::new(),
        })
    }

    pub fn delete_symbol(&mut self, id: &str, expected_hash: &str) -> Result<EditReceipt> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        let node = self.node(id)?.clone();
        if node.kind.is_skeleton() {
            bail!("`{id}` is a file or directory — delete_symbol removes code inside a file, not files");
        }
        if !hash_matches(&node.content_hash, expected_hash) {
            bail!("stale hash for `{id}` — re-read it before deleting");
        }
        // Computed before the edit, while the node is still in the graph.
        let impact = self.index.graph.impact(id, IMPACT_DEPTH);
        let file = node.file.clone();
        let mut bytes = self.read_file(&file)?;
        self.verify_on_disk(&node, &bytes)?;
        let (start, mut end) = (node.span.start_byte, node.span.end_byte);
        // Also remove one trailing newline.
        if bytes.get(end) == Some(&b'\n') {
            end += 1;
        }
        let original = bytes.clone();
        if bytes.get(end) == Some(&b'\r') && bytes.get(end + 1) == Some(&b'\n') {
            end += 2;
        }
        bytes.splice(start..end, std::iter::empty());
        check_syntax(&file, &bytes)?;

        let change = crate::txn::Change { file: file.clone(), before: Some(original), after: Some(bytes) };
        if self.apply(&format!("delete {id}"), vec![change])? {
            return Ok(self.dry_receipt(id));
        }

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
            broken: Vec::new(),
            references: Vec::new(),
            warnings,
        })
    }

    /// Rename a symbol: rewrites the definition, every resolved call site, and
    /// import statements that bind this symbol. Unresolved calls are not
    /// rewritten; remaining whole-word mentions are reported in the receipt.
    pub fn rename(&mut self, id: &str, new_name: &str) -> Result<RenameReceipt> {
        self.sync()?;
        let resolved = self.resolve(id)?;
        let id = resolved.as_str();
        if !is_identifier(new_name) {
            bail!("`{new_name}` is not a valid identifier");
        }
        let node = self.node(id)?.clone();
        if !node.kind.is_symbol() {
            bail!("`{id}` is a {:?}, not a named symbol — only symbols can be renamed", node.kind);
        }
        let old_name = node.name.clone();
        if old_name == new_name {
            bail!("`{id}` is already named `{new_name}`");
        }

        // Collect every rewrite site as (file, byte_of_name_occurrence).
        let mut sites: Vec<(String, usize)> = Vec::new();

        // 1. The definition: first whole-word occurrence of the name from the
        //    declaration, skipping any doc comment or decorator in the span.
        let decl_off = node.decl_byte.saturating_sub(node.span.start_byte);
        let def_off = find_word(node.body.as_bytes(), old_name.as_bytes(), decl_off)
            .ok_or_else(|| anyhow!("could not locate the name in the definition"))?;
        sites.push((node.file.clone(), node.span.start_byte + def_off));

        // 2. Resolved call sites, at the byte offset of the callee's name token.
        sites.extend(self.index.call_sites_of(id));

        // 3. Imports of this symbol, at the imported-name token only.
        sites.extend(self.index.import_sites_of(id));

        // Every site must hold the old name as a whole word; otherwise the
        // index and disk disagree and the rename is refused.
        for (file, off) in &sites {
            let bytes = self.read_file(file)?;
            let at = bytes.get(*off..*off + old_name.len());
            let bounded = at == Some(old_name.as_bytes())
                && (*off == 0 || !is_word_byte(bytes[*off - 1]))
                && bytes.get(*off + old_name.len()).map_or(true, |b| !is_word_byte(*b));
            if !bounded {
                bail!("index out of sync with `{file}` (expected `{old_name}` at byte {off}) — run refresh and retry; nothing was written");
            }
        }

        sites.sort();
        sites.dedup();

        // Splice each file bottom-up so offsets stay valid. All files are
        // computed and syntax-checked before any is written, so a failure
        // leaves every file unchanged.
        let mut by_file: std::collections::BTreeMap<String, Vec<usize>> = Default::default();
        for (f, b) in &sites {
            by_file.entry(f.clone()).or_default().push(*b);
        }
        let files: Vec<String> = by_file.keys().cloned().collect();
        let mut site_lines: Vec<String> = Vec::new();
        for (file, offs) in &by_file {
            let bytes = self.read_file(file)?;
            for off in offs {
                let line = bytes[..(*off).min(bytes.len())].iter().filter(|&&b| b == b'\n').count() + 1;
                site_lines.push(format!("{file}:{line}"));
            }
        }

        let mut changes: Vec<crate::txn::Change> = Vec::new();
        for (file, mut offs) in by_file {
            let mut bytes = self.read_file(&file)?;
            let original = bytes.clone();
            offs.sort_unstable_by(|a, b| b.cmp(a));
            for off in offs {
                bytes.splice(off..off + old_name.len(), new_name.bytes());
            }
            check_syntax(&file, &bytes)?;
            changes.push(crate::txn::Change { file, before: Some(original), after: Some(bytes) });
        }

        if self.apply(&format!("rename {id} to {new_name}"), changes)? {
            return Ok(RenameReceipt {
                remaining: Vec::new(),
                remaining_total: 0,
                ok: true,
                new_id: None,
                rewritten_sites: sites.len(),
                sites: site_lines,
                files_changed: files,
                warnings: vec!["dry run — nothing was written".into()],
            });
        }

        let new_id = self
            .index
            .graph
            .nodes()
            .find(|n| {
                n.file == node.file && n.name == new_name && n.span.start_byte == node.span.start_byte
            })
            .map(|n| n.id.clone());

        let (left, remaining_total) = self.grep(&format!(r"\b{}\b", regex::escape(&old_name)), None, 10)?;
        let remaining = left.iter().map(|h| format!("{} L{} {}", h.id, h.line, h.text)).collect();
        Ok(RenameReceipt {
            remaining,
            remaining_total,
            ok: true,
            new_id,
            rewritten_sites: sites.len(),
            sites: site_lines,
            files_changed: files,
            warnings: Vec::new(),
        })
    }

    /// Reverts the last `steps` transactions, newest first, each as a new
    /// transaction (so it can itself be seen in `history`). A transaction is
    /// reverted only if every file it touched still holds what it left;
    /// otherwise undo stops there, so a later change is never lost.
    pub fn undo(&mut self) -> Result<Vec<String>> {
        self.undo_steps(1)
    }

    pub fn undo_steps(&mut self, steps: usize) -> Result<Vec<String>> {
        self.sync()?;
        if self.read_only {
            bail!("this server is read-only — write tools are disabled");
        }
        self.recover_once()?;
        self.journal.ensure();
        if !self.journal.enabled() {
            bail!("undo needs the journal: {}", self.journal.disabled.clone().unwrap_or_default());
        }
        let mut restored = Vec::new();
        for _ in 0..steps.max(1) {
            // This session's own transactions first; only when it has made
            // none (after a restart, say) the newest transaction of any
            // session. Either way the files must still hold what it wrote.
            let session = self.journal.session().to_string();
            let undoable: Vec<_> = self
                .journal
                .entries()
                .into_iter()
                .rev()
                .filter(|e| e.state == "done" && !e.label.starts_with("undo"))
                .collect();
            let own = undoable.iter().find(|e| e.session == session).cloned();
            let made_here = self.journal.entries().iter().any(|e| e.session == session && !e.label.starts_with("undo"));
            let Some(entry) = (if made_here { own } else { undoable.first().cloned() })
            else {
                if restored.is_empty() {
                    bail!("nothing to undo");
                }
                break;
            };
            let mut changes = Vec::new();
            for (i, f) in entry.files.iter().enumerate() {
                let now = self.abs_path(&f.file).ok().and_then(|p| fs::read(p).ok());
                let now_hash = now.as_ref().map(|b| hex(&crate::hashing::hash_bytes(b)));
                if now_hash != f.after {
                    bail!(
                        "`{}` changed after transaction #{} ({}) — undo stopped so that change isn't lost{}",
                        f.file,
                        entry.seq,
                        entry.label,
                        if restored.is_empty() { String::new() } else { format!("; already undone: {}", restored.join(", ")) }
                    );
                }
                let before = self.journal.blob(&entry, i, false);
                if f.before.is_some() && before.is_none() {
                    bail!("the journal has lost the previous content of `{}` — cannot undo #{}", f.file, entry.seq);
                }
                changes.push(crate::txn::Change { file: f.file.clone(), before: now, after: before });
            }
            if self.read_only {
                bail!("this server is read-only — write tools are disabled");
            }
            crate::txn::commit(&self.journal, &format!("undo #{} ({})", entry.seq, entry.label), &changes)?;
            self.journal.set_state(entry.seq, "undone")?;
            restored.extend(entry.files.iter().map(|f| f.file.clone()));
        }
        self.sync()?;
        self.persist();
        Ok(restored)
    }

    // -- internals ------------------------------------------------------------

    fn map_dir(&self, dir: &Node, depth: u32) -> MapDir {
        let kids = self.contained(&dir.id);
        self.map_children(dir.id.clone(), kids, depth)
    }

    fn map_children(&self, name: String, kids: Vec<&Node>, depth: u32) -> MapDir {
        let mut out = MapDir { dir: name, collapsed: None, dirs: Vec::new(), files: Vec::new() };
        let n_files = kids.iter().filter(|k| k.kind != SymbolKind::Dir).count();
        for child in &kids {
            if child.kind == SymbolKind::Dir {
                if depth == 0 {
                    out.dirs.push(self.collapsed(child));
                } else {
                    out.dirs.push(self.map_dir(child, depth - 1));
                }
            }
        }
        for child in kids.into_iter().filter(|k| k.kind != SymbolKind::Dir).take(MAP_FILES_PER_DIR) {
            out.files.push(self.map_file(child));
        }
        if n_files > MAP_FILES_PER_DIR {
            out.collapsed = Some(format!(
                "{n_files} files, first {MAP_FILES_PER_DIR} listed — use outline on this dir for all"
            ));
        }
        out
    }

    /// A dir below the requested depth: just what it holds.
    fn collapsed(&self, dir: &Node) -> MapDir {
        let (mut files, mut dirs) = (0usize, 0usize);
        let mut stack = vec![dir.id.clone()];
        while let Some(d) = stack.pop() {
            for k in self.contained(&d) {
                if k.kind == SymbolKind::Dir {
                    dirs += 1;
                    stack.push(k.id.clone());
                } else {
                    files += 1;
                }
            }
        }
        MapDir {
            dir: dir.id.clone(),
            collapsed: Some(format!("{files} files in {dirs} subdirs — map path='{}' to expand", dir.id)),
            dirs: Vec::new(),
            files: Vec::new(),
        }
    }

    fn map_file(&self, file: &Node) -> MapFile {
        let symbols: Vec<String> = self
            .contained(&file.id)
            .into_iter()
            .filter(|c| c.kind.is_symbol())
            .map(|c| c.id.split_once('#').map_or(c.id.as_str(), |(_, chain)| chain).to_string())
            .collect();
        let total = symbols.len();
        let mut contains: Vec<String> = symbols.into_iter().take(MAP_SYMBOLS_PER_FILE).collect();
        if total > MAP_SYMBOLS_PER_FILE {
            contains.push(format!("+{} more", total - MAP_SYMBOLS_PER_FILE));
        }
        MapFile { file: file.id.clone(), lang: file.lang.to_string(), contains }
    }

    /// Contains-children of a node, sorted dirs first, files last, otherwise
    /// by start byte, then by id.
    fn contained(&self, id: &str) -> Vec<&Node> {
        let g = &self.index.graph;
        let mut kids: Vec<&Node> = g
            .out_edges(id)
            .into_iter()
            .filter(|e| e.kind == EdgeKind::Contains)
            .filter_map(|e| g.node(&e.to))
            .collect();
        kids.sort_by(|a, b| {
            (a.kind != SymbolKind::Dir, a.kind == SymbolKind::File, a.span.start_byte, &a.id)
                .cmp(&(b.kind != SymbolKind::Dir, b.kind == SymbolKind::File, b.span.start_byte, &b.id))
        });
        kids
    }

    fn children_of(&self, id: &str, nested: bool) -> Vec<OutlineEntry> {
        self.contained(id)
            .into_iter()
            .map(|c| OutlineEntry {
                id: c.id.clone(),
                kind: format!("{:?}", c.kind),
                lines: if c.kind.is_skeleton() {
                    String::new()
                } else {
                    format!("{}-{}", c.span.start_line + 1, c.span.end_line + 1)
                },
                signature: c.signature.clone(),
                members: if nested && !c.kind.is_skeleton() {
                    self.children_of(&c.id, true)
                } else {
                    Vec::new()
                },
            })
            .collect()
    }

    /// Refuse edits to pure structure, with a pointer to what to edit instead.
    fn ensure_editable(&self, node: &Node) -> Result<()> {
        match node.kind {
            SymbolKind::Dir => bail!(
                "`{}` is a directory — edit the files inside it (use outline to list them)",
                node.id
            ),
            SymbolKind::File if node.lang == crate::lang::OPAQUE_LANG => bail!(
                "`{}` is binary or too large to load — it can't be edited through the mask",
                node.id
            ),
            SymbolKind::File if is_container_box(node) => bail!(
                "`{}` is a parsed file — edit its heading, symbols or loose regions \
                 (use outline to list them), or add_symbol to insert new code",
                node.id
            ),
            _ => Ok(()),
        }
    }

    fn node(&self, id: &str) -> Result<&Node> {
        self.index.graph.node(id).ok_or_else(|| {
            anyhow!("unknown symbol `{id}` — use search to find the exact id")
        })
    }

    /// The absolute path for a repo-relative path — refusing anything that
    /// could land outside the repo (see `txn::safe_path`). Every read of the
    /// mask goes through here; writes go through `txn::commit`.
    fn abs_path(&self, rel: &str) -> Result<PathBuf> {
        crate::txn::safe_path(&self.root, rel)
    }

    /// Checks that the node's byte range in `bytes` (the file as read from
    /// disk) still hashes to the indexed `content_hash`. `refresh` trusts an
    /// unchanged size and mtime, which can miss edits (`cp -p`, `rsync -a`,
    /// two writes in one clock tick). On mismatch the file is re-indexed and
    /// an error is returned.
    fn verify_on_disk(&mut self, node: &Node, bytes: &[u8]) -> Result<()> {
        let region = bytes.get(node.span.start_byte..node.span.end_byte);
        let fresh = region.map_or(false, |r| crate::hashing::hash_bytes(r) == node.content_hash);
        if fresh {
            return Ok(());
        }
        let file = node.file.clone();
        self.index.update(&self.root, &[file.clone()], &[])?;
        self.dirty = true;
        bail!(
            "`{file}` changed on disk since it was indexed — the index is refreshed now; \
             read `{}` again and retry (nothing was written)",
            node.id
        )
    }

    fn read_file(&self, rel: &str) -> Result<Vec<u8>> {
        fs::read(self.abs_path(rel)?).map_err(|e| anyhow!("cannot read `{rel}`: {e}"))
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
                broken: self.broken_by_signature_change(id, old),
                references: if signature_changed(old, n) { self.value_references(id) } else { Vec::new() },
                warnings,
            }),
            None if old.kind.is_region() => {
                // Heading and loose regions are identified by position, so an
                // edit that empties one or turns it into a definition removes
                // its id. Report the nodes that now start in its old range.
                let mut new_ids: Vec<String> = self
                    .index
                    .graph
                    .nodes()
                    .filter(|n| {
                        n.file == old.file
                            && !n.kind.is_skeleton()
                            && n.span.start_byte >= old.span.start_byte
                            && n.span.start_byte < old.span.start_byte + old.body.len().max(1) + 1
                    })
                    .map(|n| n.id.clone())
                    .collect();
                new_ids.sort();
                warnings.push(format!(
                    "the {:?} region no longer exists under this id — its code now lives in: {}",
                    old.kind,
                    if new_ids.is_empty() { "(nothing — it was emptied)".to_string() } else { new_ids.join(", ") }
                ));
                Ok(EditReceipt {
                    ok: true,
                    symbol: id.to_string(),
                    new_hash: None,
                    id_changed: true,
                    new_ids,
                    impact: Vec::new(),
                    broken: Vec::new(),
                    references: Vec::new(),
                    warnings,
                })
            }
            None => {
                // The definition's name changed: report the symbols that now
                // start at the same byte offset.
                let mut new_ids: Vec<String> = self
                    .index
                    .graph
                    .nodes()
                    .filter(|n| {
                        // Only symbols count, not loose regions.
                        n.file == old.file
                            && n.kind.is_symbol()
                            && n.span.start_byte == old.span.start_byte
                    })
                    .map(|n| n.id.clone())
                    .collect();
                new_ids.sort();

                if new_ids.is_empty() {
                    // No symbol starts at the old location. The edit is already
                    // on disk (e.g. a file with no grammar, or code that parses
                    // as something else), so return `ok: false` and suggest undo.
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
                        broken: Vec::new(),
                        references: Vec::new(),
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
                    broken: Vec::new(),
                    references: Vec::new(),
                    warnings,
                })
            }
        }
    }
}

/// Adjust `old`/`new` when `old` is not found verbatim in `body`: converts
/// `\n` to `\r\n` if the body uses CRLF, or drops trailing whitespace from
/// `old` (and the same suffix from `new`). Returns the inputs unchanged
/// otherwise.
fn match_line_endings(body: &str, old: &str, new: &str) -> (String, String) {
    if body.contains(old) {
        let new = if body.contains("\r\n") && !new.contains('\r') { new.replace('\n', "\r\n") } else { new.to_string() };
        return (old.to_string(), new);
    }
    let (mut o, mut n) = (old.to_string(), new.to_string());
    if body.contains("\r\n") && !o.contains('\r') {
        o = o.replace('\n', "\r\n");
        n = n.replace('\n', "\r\n");
        if body.contains(&o) {
            return (o, n);
        }
    }
    let trimmed = o.trim_end();
    let at_line_end = |t: &str| {
        body.match_indices(t).any(|(i, _)| {
            let rest = &body[i + t.len()..];
            rest.is_empty() || rest.starts_with('\n') || rest.starts_with("\r\n") || rest.starts_with([' ', '\t'])
                && rest.trim_start_matches([' ', '\t']).starts_with(['\n', '\r'])
        })
    };
    if !trimmed.is_empty() && trimmed.len() < o.len() && body.contains(trimmed) && at_line_end(trimmed) {
        let suffix = &o[trimmed.len()..];
        let n2 = n.strip_suffix(suffix).map(str::to_string).unwrap_or_else(|| n.trim_end().to_string());
        return (trimmed.to_string(), n2);
    }
    (old.to_string(), new.to_string())
}

/// Error-message suffix for a failed match: up to 5 lines of the node that
/// contain the longest word of `old`'s first non-blank line.
fn near_matches(node: &Node, old: &str) -> String {
    let first = old.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    let key = first
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .max_by_key(|w| w.len())
        .unwrap_or("");
    let lines: Vec<String> = node
        .body
        .lines()
        .enumerate()
        .filter(|(_, l)| !key.is_empty() && l.contains(key))
        .take(5)
        .map(|(i, l)| format!("  L{}: {}", node.span.start_line as usize + 1 + i, l.trim_end_matches('\r')))
        .collect();
    if lines.is_empty() {
        format!(" No line contains `{key}`; read the node to see its current source.")
    } else {
        format!(" Closest lines (copy `old` exactly from these):\n{}", lines.join("\n"))
    }
}

/// The call expression around a call site: from the start of its line through
/// the balanced closing parenthesis (or end of line if none opens), with
/// whitespace collapsed and output capped at 300 characters.
fn call_expression(bytes: &[u8], at: usize) -> String {
    let start = bytes[..at].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    let mut depth = 0i32;
    let mut end = bytes.len();
    let mut opened = false;
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate().skip(at) {
        if let Some(q) = quote {
            if b == q && bytes[i - 1] != b'\\' {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => {
                depth += 1;
                opened = true;
            }
            b')' => {
                depth -= 1;
                if opened && depth <= 0 {
                    end = i + 1;
                    break;
                }
            }
            b'\n' if !opened => {
                end = i;
                break;
            }
            _ => {}
        }
        if i - at > 600 {
            end = i;
            break;
        }
    }
    let text = String::from_utf8_lossy(&bytes[start..end]);
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 300 {
        format!("{}…", flat.chars().take(300).collect::<String>())
    } else {
        flat
    }
}

/// True if `given` is the full hex hash or a prefix of at least 8 hex chars
/// (case-insensitive).
fn hash_matches(actual: &[u8; 32], given: &str) -> bool {
    let given = given.trim().to_lowercase();
    given.len() >= 8 && hex(actual).starts_with(&given)
}

/// Is this node part of vendored/generated code (a node in a vendored file,
/// or a directory under a vendor-style path)?
fn hidden(n: &Node, vendored: &std::collections::HashSet<String>) -> bool {
    vendored.contains(n.file.as_str())
        || (n.kind == SymbolKind::Dir && n.id.split('/').any(|seg| VENDOR_DIRS.contains(&seg)))
}

use crate::walk::VENDOR_DIRS;

fn is_vendored(file: &Node) -> bool {
    if file.id.split('/').any(|seg| VENDOR_DIRS.contains(&seg)) || file.id.contains(".min.") {
        return true;
    }
    let lines = file.span.end_line as usize + 1;
    file.span.end_byte > 2000 && file.span.end_byte / lines > 300
}

/// A node whose content is its children: a dir, or a file a grammar parsed.
fn is_container_box(node: &Node) -> bool {
    node.kind == SymbolKind::Dir || (node.kind == SymbolKind::File && node.lang != crate::lang::TEXT_LANG && node.lang != crate::lang::OPAQUE_LANG)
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

}

/// The import statement in `bytes` that binds `name`, as (1-based line,
/// trimmed text): `import name`, `import x as name`, `from m import name`,
/// `from m import x as name`, `import name from`, `import * as name from`,
/// `use a::name`.
fn import_binding(bytes: &[u8], name: &str) -> Option<(u32, String)> {
    let text = String::from_utf8_lossy(bytes);
    for (i, line) in text.lines().enumerate() {
        let t = line.trim();
        if !(t.starts_with("import ") || t.starts_with("from ") || t.starts_with("use ")) {
            continue;
        }
        let names = if t.starts_with("from ") && t.contains(" import ") {
            t.split(" import ").nth(1).unwrap_or("")
        } else {
            t
        };
        let binds = names
            .split(|c: char| c == ',' || c == '{' || c == '}' || c == '(' || c == ')' || c == ';')
            .map(str::trim)
            .any(|part| {
                let last = part.rsplit(|c: char| c == ' ' || c == ':').next().unwrap_or("");
                let alias = part.split(" as ").nth(1).map(str::trim);
                // `import a.b` binds `a`; `from m import b` binds `b`.
                let bound = if t.starts_with("import ") {
                    part.trim_start_matches("import ").split('.').next().unwrap_or("").trim()
                } else {
                    last
                };
                alias == Some(name) || (alias.is_none() && bound == name)
            })
            || t.split_whitespace().collect::<Vec<_>>().windows(2).any(|w| w[0] == "as" && w[1] == name)
            || (t.starts_with("import ") && t.split_whitespace().nth(1) == Some(name));
        if binds {
            return Some((i as u32 + 1, t.chars().take(160).collect()));
        }
    }
    None
}

/// True when the import line names the module `stem` as a whole path segment.
fn names_module(line: &str, stem: &str) -> bool {
    line.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|seg| seg == stem)
}

/// Whether the declaration changed: the full parameter list for Python
/// (it may span several lines), the first signature line otherwise.
fn signature_changed(old: &Node, new: &Node) -> bool {
    if new.lang == "python" {
        if let (Some(a), Some(b)) = (
            crate::arity::param_text(&old.body, &old.name),
            crate::arity::param_text(&new.body, &new.name),
        ) {
            return a != b;
        }
    }
    old.signature != new.signature
}

/// Byte offset just past the parenthesis matching the one at `open`.
fn close_paren(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in text[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + i + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// The call starting at `at` (the callee name, or the start of the call
/// expression) through its balanced closing parenthesis, with `#` comments
/// removed and whitespace collapsed. Strings are skipped when matching
/// parentheses; escaped quotes do not end a string.
fn call_text(bytes: &[u8], at: usize) -> String {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = at;
    while i < bytes.len() && i - at < 4000 {
        let c = bytes[i];
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                let mut n = 0;
                while n < out.len() - 1 && out[out.len() - 2 - n] == b'\\' {
                    n += 1;
                }
                if n % 2 == 0 {
                    quote = None;
                }
            }
            i += 1;
            continue;
        }
        match c {
            b'#' => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'"' | b'\'' => quote = Some(c),
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    out.push(c);
                    break;
                }
            }
            b'\n' if depth == 0 => break,
            _ => {}
        }
        out.push(c);
        i += 1;
    }
    String::from_utf8_lossy(&out).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `text` with its line endings converted to CRLF when the file uses CRLF.
fn match_eol(file_bytes: &[u8], text: &str) -> String {
    let crlf = file_bytes.windows(2).any(|w| w == b"\r\n");
    if crlf && !text.contains('\r') {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}
