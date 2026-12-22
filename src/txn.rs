//! Transactions: the one path by which the mask changes files on disk.
//!
//! A transaction is a set of whole-file changes (new content, or deletion).
//! `commit`:
//! 1. checks every path against the write policy (inside the repo, not in
//!    `.git/` or `.codeline/`, not hidden or ignored, not read-only or
//!    hard-linked);
//! 2. takes the repo lock (`.codeline/lock`), so two processes never
//!    interleave writes;
//! 3. checks that every file still holds exactly the bytes the change was
//!    computed from, so a concurrent edit is never overwritten;
//! 4. writes each new file to a fresh temp file next to it (created
//!    exclusively, so a planted symlink cannot redirect it), with the
//!    original's permissions, and syncs it;
//! 5. records the transaction in the journal (`.codeline/journal/`), with
//!    the before and after content of every file;
//! 6. renames the temp files into place and deletes files to delete. If
//!    any step fails, files already changed are restored and the journal
//!    entry is marked rolled back: either every file changes or none does;
//! 7. syncs the directories, marks the entry done and appends a line to the
//!    audit log (`.codeline/journal.log`).
//!
//! A crash between 5 and 7 leaves a pending entry; `recover` (run when the
//! mask opens) restores those files to their previous content.
//! The journal keeps the last `KEEP` transactions, which is what `undo`
//! steps back through.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Transactions kept in the journal.
const KEEP: usize = 50;
/// Directory components a client may never write into.
const PROTECTED: &[&str] = &[".git", ".codeline", ".hg", ".svn"];

/// One file's change: `after == None` deletes the file; `before == None`
/// means it did not exist.
#[derive(Debug, Clone)]
pub struct Change {
    pub file: String,
    pub before: Option<Vec<u8>>,
    pub after: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntryFile {
    pub file: String,
    pub before: Option<String>,
    pub after: Option<String>,
}

/// A journal entry (`.codeline/journal/<seq>/meta.json`); blobs are stored
/// next to it as `<i>.before` and `<i>.after`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub time: u64,
    pub label: String,
    /// pending | done | rolled_back | undone
    pub state: String,
    pub files: Vec<EntryFile>,
    /// The process session that made the transaction; undo reverts only
    /// its own session's transactions.
    #[serde(default)]
    pub session: String,
    /// Keyed hash of every other field with the user's journal key (kept
    /// outside the repository). Entries that do not verify are ignored, so a
    /// journal planted in a cloned repo is never replayed.
    #[serde(default)]
    pub mac: String,
}

impl Entry {
    /// The signed content: every field but the MAC, as canonical JSON, bound
    /// to the repository it belongs to.
    fn body(&self, repo: &Path) -> Vec<u8> {
        serde_json::to_vec(&(
            repo.to_string_lossy(),
            self.seq,
            self.time,
            &self.label,
            &self.state,
            &self.session,
            self.files.iter().map(|f| (&f.file, &f.before, &f.after)).collect::<Vec<_>>(),
        ))
        .unwrap_or_default()
    }

    fn sign(&mut self, key: &[u8; 32], repo: &Path) {
        self.mac = blake3::keyed_hash(key, &self.body(repo)).to_hex().to_string();
    }

    fn verifies(&self, key: &[u8; 32], repo: &Path) -> bool {
        let want = blake3::keyed_hash(key, &self.body(repo)).to_hex().to_string();
        crate::netguard::ct_eq(want.as_bytes(), self.mac.as_bytes())
    }
}

/// The per-user journal key: `$XDG_CONFIG_HOME/codeline/journal.key` (or
/// `~/.config/codeline/journal.key`), 32 random bytes, created 0600. `None`
/// when it cannot be read or created; the journal is then disabled.
fn journal_key() -> Option<[u8; 32]> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("codeline"));
    let path = dir?.join("journal.key");
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.is_file() {
            return None;
        }
        return <[u8; 32]>::try_from(fs::read(&path).ok()?.as_slice()).ok();
    }
    let mut k = [0u8; 32];
    getrandom::getrandom(&mut k).ok()?;
    fs::create_dir_all(path.parent()?).ok()?;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut fh = opts.open(&path).ok()?;
    fh.write_all(&k).ok()?;
    fh.sync_all().ok()?;
    Some(k)
}

/// The directory that holds the repository lock: the git top level above
/// `root` when there is one (so servers on a repository and on one of its
/// subdirectories exclude each other), else `root`.
fn lock_root(root: &Path) -> PathBuf {
    let mut dir = root.to_path_buf();
    loop {
        if fs::symlink_metadata(dir.join(".git")).is_ok() {
            return dir;
        }
        if !dir.pop() {
            return root.to_path_buf();
        }
    }
}

/// A random id for this process's session.
fn new_session() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    hex8(&b)
}

/// The journal, or none when `.codeline` cannot be used (a symlink, or not
/// writable): transactions then still apply atomically, but there is no
/// history and no undo across restarts.
pub struct Journal {
    root: PathBuf,
    dir: Option<PathBuf>,
    key: [u8; 32],
    session: String,
    /// Why the journal is off, when it is.
    pub disabled: Option<String>,
}

/// True if `path` exists and is a symlink.
fn is_symlink(path: &Path) -> bool {
    fs::symlink_metadata(path).map_or(false, |m| m.file_type().is_symlink())
}

impl Journal {
    /// Opens the journal in `<root>/.codeline/journal`. With `create`
    /// false (read-only servers) nothing is created on disk.
    pub fn open(root: &Path, create: bool) -> Journal {
        // Entries are bound to the repository path, so use one spelling of
        // it: the same repository reached through a symlink (macOS's /var →
        // /private/var, say) must verify the same entries.
        let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let root = canonical.as_path();
        let base = root.join(".codeline");
        let usable = match fs::symlink_metadata(&base) {
            Ok(m) => m.is_dir() && !m.file_type().is_symlink(),
            Err(_) => create && create_private_dir(&base),
        };
        let key = journal_key();
        if usable && create {
            // The state directory holds copies of edited files.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&base, fs::Permissions::from_mode(0o700));
            }
            // Keep the state directory out of git without touching the
            // repository's own ignore files.
            let gi = base.join(".gitignore");
            if fs::symlink_metadata(&gi).is_err() {
                let _ = fs::write(&gi, "*\n");
            }
        }
        let jdir = base.join("journal");
        let dir = (usable && !is_symlink(&jdir)).then_some(jdir);
        if let Some(d) = &dir {
            if create {
                let _ = create_private_dir(d);
            }
        }
        let dir = dir.filter(|d| d.is_dir() && key.is_some());
        let disabled = if key.is_none() {
            Some("the per-user journal key (~/.config/codeline/journal.key) cannot be read or created".to_string())
        } else if dir.is_none() {
            Some("the journal directory .codeline/journal is missing or unusable".to_string())
        } else {
            None
        };
        Journal { root: root.to_path_buf(), dir, key: key.unwrap_or([0; 32]), session: new_session(), disabled }
    }

    /// Creates the journal on disk if it is not there yet (the first write of
    /// a mask opened without creating anything).
    pub fn ensure(&mut self) {
        if self.dir.is_none() {
            let session = std::mem::take(&mut self.session);
            *self = Journal::open(&self.root, true);
            self.session = session;
        }
    }

    /// Sets the session that new transactions are recorded under, and that
    /// undo reverts (one per MCP client).
    pub fn set_session(&mut self, session: &str) {
        self.session = session.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(64).collect();
    }

    pub fn enabled(&self) -> bool {
        self.dir.is_some()
    }

    /// All entries that verify with this user's key, oldest first. Entries
    /// in symlinked directories, unsigned or tampered entries are ignored.
    pub fn entries(&self) -> Vec<Entry> {
        let Some(dir) = &self.dir else { return Vec::new() };
        let mut out: Vec<Entry> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().map_or(false, |t| t.is_dir()))
            .filter(|e| !is_symlink(&e.path().join("meta.json")))
            .filter_map(|e| fs::read(e.path().join("meta.json")).ok())
            .filter_map(|b| serde_json::from_slice::<Entry>(&b).ok())
            .filter(|e| e.verifies(&self.key, &self.root))
            .collect();
        out.sort_by_key(|e: &Entry| e.seq);
        out
    }

    fn entry_dir(&self, seq: u64) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(format!("{seq:08}")))
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    /// Content of a file before (`after = false`) or after a transaction,
    /// only if it hashes to what the signed entry recorded.
    pub fn blob(&self, entry: &Entry, index: usize, after: bool) -> Option<Vec<u8>> {
        let d = self.entry_dir(entry.seq)?;
        let path = d.join(format!("{index}.{}", if after { "after" } else { "before" }));
        if is_symlink(&path) {
            return None;
        }
        let bytes = fs::read(path).ok()?;
        let f = entry.files.get(index)?;
        let want = if after { f.after.as_deref() } else { f.before.as_deref() }?;
        (hex(&blake3::hash(&bytes).into()) == want).then_some(bytes)
    }

    fn write_entry(&self, entry: &Entry, changes: Option<&[Change]>) -> Result<()> {
        let Some(d) = self.entry_dir(entry.seq) else { return Ok(()) };
        if is_symlink(&d) {
            bail!("journal entry directory is a symlink");
        }
        create_private_dir(&d);
        let mut entry = entry.clone();
        entry.sign(&self.key, &self.root);
        let entry = &entry;
        if let Some(changes) = changes {
            for (i, c) in changes.iter().enumerate() {
                if let Some(b) = &c.before {
                    write_synced(&d.join(format!("{i}.before")), b)?;
                }
                if let Some(a) = &c.after {
                    write_synced(&d.join(format!("{i}.after")), a)?;
                }
            }
        }
        let tmp = d.join("meta.json.tmp");
        write_synced(&tmp, &serde_json::to_vec_pretty(entry)?)?;
        fs::rename(&tmp, d.join("meta.json"))?;
        sync_parent(&d.join("meta.json"));
        Ok(())
    }

    pub fn set_state(&self, seq: u64, state: &str) -> Result<()> {
        let Some(mut e) = self.entries().into_iter().find(|e| e.seq == seq) else { return Ok(()) };
        e.state = state.to_string();
        self.write_entry(&e, None)
    }

    /// One above the highest entry directory name, valid or not, so a
    /// planted or damaged directory is never reused or written into.
    fn next_seq(&self) -> u64 {
        let Some(dir) = &self.dir else { return 0 };
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.parse::<u64>().ok()))
            .max()
            .map_or(1, |m| m + 1)
    }

    fn prune(&self) {
        let entries = self.entries();
        if entries.len() > KEEP {
            for e in &entries[..entries.len() - KEEP] {
                if let Some(d) = self.entry_dir(e.seq) {
                    let _ = fs::remove_dir_all(d);
                }
            }
        }
    }

    fn audit(&self, entry: &Entry) {
        let Some(dir) = &self.dir else { return };
        let Some(log) = dir.parent().map(|p| p.join("journal.log")) else { return };
        if is_symlink(&log) {
            return;
        }
        let files: Vec<String> = entry
            .files
            .iter()
            .map(|f| {
                format!(
                    "{} {}→{}",
                    f.file,
                    f.before.as_deref().map_or("(new)", |h| &h[..12]),
                    f.after.as_deref().map_or("(deleted)", |h| &h[..12])
                )
            })
            .collect();
        if let Ok(mut fh) = fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(fh, "{} #{} {} {}: {}", entry.time, entry.seq, entry.state, entry.label, files.join(", "));
        }
    }

    /// Restores files of pending entries (a crash during a commit) to their
    /// previous content, where they hold the new content or a mix. Returns the
    /// restored files.
    pub fn recover(&self) -> Vec<String> {
        let mut restored = Vec::new();
        // A commit holds the repo lock from its checks until its entry is
        // marked done, so under the lock a pending entry is one whose writer
        // died, never one still in progress in another process.
        let Ok(_lock) = RepoLock::acquire(&self.root) else { return restored };
        for e in self.entries().into_iter().filter(|e| e.state == "pending") {
            let mut complete = true;
            for (i, f) in e.files.iter().enumerate() {
                // The same policy as any write, on top of the signature.
                let Ok(path) = check_writable(&self.root, &f.file) else {
                    complete = false;
                    continue;
                };
                let now = fs::read(&path).ok().map(|b| hex(&blake3::hash(&b).into()));
                if now.as_deref() == f.before.as_deref() {
                    continue; // never changed
                }
                // Restore only a file that holds exactly what the transaction
                // wrote; anything else is someone's later change and is kept.
                if now.as_deref() != f.after.as_deref() {
                    complete = false;
                    continue;
                }
                let ok = match (&f.before, self.blob(&e, i, false)) {
                    (Some(_), Some(b)) => replace_file(&path, &b).is_ok(),
                    (None, _) => fs::remove_file(&path).is_ok(),
                    (Some(_), None) => false,
                };
                if ok {
                    restored.push(f.file.clone());
                } else {
                    complete = false;
                }
            }
            if complete {
                let _ = self.set_state(e.seq, "rolled_back");
            }
            // Temp files a crash left next to the files of this transaction.
            for f in &e.files {
                remove_stale_temps(&self.root, &f.file);
            }
        }
        restored
    }
}

/// The absolute path for a repo-relative path, refusing anything that could
/// land outside the repo: absolute paths, `..`, backslashes, NUL, and
/// symlinks (of the file or a parent) resolving outside the root.
pub fn safe_path(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel = rel.trim().trim_start_matches("./");
    let p = Path::new(rel);
    if rel.is_empty()
        || rel.contains('\0')
        || rel.contains('\\')
        || p.is_absolute()
        || p.components().any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        bail!("`{rel}` is not a path inside the repo — use a repo-relative path like src/app.py");
    }
    let joined = root.join(p);
    let real_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut probe = joined.clone();
    while fs::symlink_metadata(&probe).is_err() {
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    let real = probe.canonicalize().unwrap_or_else(|_| probe.clone());
    if !real.starts_with(&real_root) {
        bail!("`{rel}` resolves outside the repo (symlink?) — refusing");
    }
    if probe == joined {
        return Ok(real);
    }
    Ok(joined)
}

/// Checks that a client may write `rel`: a safe path, not inside a
/// protected directory, no hidden component, not matched by an ignore file,
/// and (when it exists) a regular, writable file with one link.
pub fn check_writable(root: &Path, rel: &str) -> Result<PathBuf> {
    let path = safe_path(root, rel)?;
    let rel = rel.trim().trim_start_matches("./");
    // No component may be a symlink: the policy below is checked on the
    // path as written, so it must also be where the write lands.
    let mut walk = root.to_path_buf();
    for comp in Path::new(rel).components() {
        walk = walk.join(comp);
        if is_symlink(&walk) {
            bail!("`{rel}` goes through a symlink (`{}`) — the mask does not write through symlinks", walk.strip_prefix(root).unwrap_or(&walk).display());
        }
    }
    for comp in Path::new(rel).components() {
        let c = comp.as_os_str().to_string_lossy();
        if PROTECTED.contains(&c.as_ref()) {
            bail!("`{rel}` is inside `{c}/` — the mask never writes there");
        }
        if c.starts_with('.') {
            bail!("`{rel}` is a hidden path — the mask only writes files it indexes");
        }
    }
    if is_ignored(root, rel) {
        bail!("`{rel}` is ignored by the repository's ignore files — the mask only writes files it indexes");
    }
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if !meta.is_file() {
            bail!("`{rel}` is not a regular file");
        }
        if meta.permissions().readonly() {
            bail!("`{rel}` is read-only on disk — refusing to change it");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() > 1 {
                bail!("`{rel}` has {} hard links — writing would split them; refusing", meta.nlink());
            }
        }
    }
    Ok(path)
}

/// True if `rel` is matched by `.gitignore` files on its path, `.ignore`
/// files, or `.git/info/exclude`.
fn is_ignored(root: &Path, rel: &str) -> bool {
    // Ignore files apply from the git top level down, as for the walker.
    let top = lock_root(root);
    let rel_top = root.strip_prefix(&top).map(|p| p.join(rel)).unwrap_or_else(|_| PathBuf::from(rel));
    let rel_top_s = rel_top.to_string_lossy().to_string();
    let mut b = ignore::gitignore::GitignoreBuilder::new(&top);
    let _ = b.add(top.join(".git/info/exclude"));
    let mut dir = top.clone();
    let _ = b.add(dir.join(".gitignore"));
    let _ = b.add(dir.join(".ignore"));
    let rel = rel_top_s.as_str();
    let comps: Vec<_> = Path::new(rel).components().collect();
    for c in comps.iter().take(comps.len().saturating_sub(1)) {
        dir = dir.join(c);
        let _ = b.add(dir.join(".gitignore"));
        let _ = b.add(dir.join(".ignore"));
    }
    let local = match b.build() {
        Ok(gi) => gi.matched_path_or_any_parents(rel, false).is_ignore(),
        Err(_) => false,
    };
    // The user's global excludes file, checked on the path and each parent.
    let (global, _) = ignore::gitignore::Gitignore::global();
    let mut prefix = PathBuf::new();
    let comps: Vec<_> = Path::new(rel).components().collect();
    let global_hit = comps.iter().enumerate().any(|(i, c)| {
        prefix.push(c);
        global.matched(&prefix, i + 1 < comps.len()).is_ignore()
    });
    local || global_hit
}

/// Applies `changes` atomically (see the module docs). `label` names the
/// transaction in the journal. Returns the journal sequence number (0 when
/// the journal is disabled).
pub fn commit(journal: &Journal, label: &str, changes: &[Change]) -> Result<u64> {
    if changes.is_empty() {
        bail!("nothing to change");
    }
    let root = &journal.root;
    // 1. policy
    let mut paths = Vec::new();
    for c in changes {
        paths.push(check_writable(root, &c.file)?);
    }
    // 2. lock
    let _lock = RepoLock::acquire(root)?;
    // 3. nothing changed underneath
    for (c, path) in changes.iter().zip(&paths) {
        let now = fs::read(path).ok();
        if now != c.before {
            bail!(
                "`{}` changed on disk while this edit was being prepared — nothing was written; read it again and retry",
                c.file
            );
        }
    }
    // 4. stage
    let mut staged: Vec<Option<PathBuf>> = Vec::new();
    for (c, path) in changes.iter().zip(&paths) {
        match &c.after {
            Some(bytes) => match stage(path, bytes) {
                Ok(tmp) => staged.push(Some(tmp)),
                Err(e) => {
                    cleanup(&staged);
                    return Err(e.context(format!("could not stage `{}` — nothing was written", c.file)));
                }
            },
            None => staged.push(None),
        }
    }
    // 5. journal
    let seq = if journal.enabled() { journal.next_seq() } else { 0 };
    let mut entry = Entry {
        seq,
        time: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        label: label.to_string(),
        state: "pending".into(),
        session: journal.session.clone(),
        mac: String::new(),
        files: changes
            .iter()
            .map(|c| EntryFile {
                file: c.file.clone(),
                before: c.before.as_ref().map(|b| hex(&blake3::hash(b).into())),
                after: c.after.as_ref().map(|b| hex(&blake3::hash(b).into())),
            })
            .collect(),
    };
    if journal.enabled() {
        if let Err(e) = journal.write_entry(&entry, Some(changes)) {
            cleanup(&staged);
            return Err(e.context("could not write the journal — nothing was written"));
        }
    }
    // 6. apply, rolling back on failure
    let mut applied: Vec<usize> = Vec::new();
    let mut failure: Option<anyhow::Error> = None;
    for (i, (c, path)) in changes.iter().zip(&paths).enumerate() {
        let r = match &staged[i] {
            Some(tmp) => fs::rename(tmp, path).map_err(anyhow::Error::from),
            None => fs::remove_file(path).map_err(anyhow::Error::from),
        };
        match r {
            Ok(()) => applied.push(i),
            Err(e) => {
                failure = Some(e.context(format!("could not write `{}`", c.file)));
                break;
            }
        }
    }
    if let Some(err) = failure {
        let mut not_restored = Vec::new();
        for &i in applied.iter().rev() {
            let ok = match &changes[i].before {
                Some(b) => replace_file(&paths[i], b).is_ok(),
                None => fs::remove_file(&paths[i]).is_ok(),
            };
            if !ok {
                not_restored.push(changes[i].file.clone());
            }
        }
        cleanup(&staged);
        // A complete rollback closes the entry; a partial one leaves it
        // pending, so the next open restores the files still changed.
        if not_restored.is_empty() {
            entry.state = "rolled_back".into();
            let _ = journal.write_entry(&entry, None);
        }
        journal.audit(&entry);
        if not_restored.is_empty() {
            return Err(err.context("the transaction was rolled back — no file was changed"));
        }
        bail!(
            "{err:#}; rolling back failed for: {} — those files hold the new content; they are restored the next time the repository is opened",
            not_restored.join(", ")
        );
    }
    // 7. durability and bookkeeping
    for path in &paths {
        sync_parent(path);
    }
    entry.state = "done".into();
    let _ = journal.write_entry(&entry, None);
    journal.audit(&entry);
    journal.prune();
    Ok(seq)
}

/// Writes `bytes` to a new temp file next to `path` and syncs it. The name is
/// random and the file is created exclusively, so an existing file or symlink
/// at that name makes it fail rather than be followed. The temp file gets
/// the target's permissions (or 0644 for a new file) from the start.
fn stage(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| anyhow!("no parent directory"))?;
    fs::create_dir_all(parent)?;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let mut rnd = [0u8; 8];
    getrandom::getrandom(&mut rnd).map_err(|e| anyhow!("random: {e}"))?;
    let tmp = parent.join(format!(".{name}.{}.codeline-tmp", hex8(&rnd)));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(0o644);
        opts.mode(mode);
    }
    let mut fh = opts.open(&tmp).with_context(|| format!("cannot create a temp file in {}", parent.display()))?;
    let written = fh.write_all(bytes).and_then(|_| fh.sync_all());
    if let Err(e) = written {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(m) = fs::metadata(path) {
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(m.permissions().mode() & 0o7777));
        }
    }
    Ok(tmp)
}

/// Replaces `path` with `bytes` through a staged temp file (used to restore).
fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = stage(path, bytes)?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.into());
    }
    sync_parent(path);
    Ok(())
}

fn cleanup(staged: &[Option<PathBuf>]) {
    for t in staged.iter().flatten() {
        let _ = fs::remove_file(t);
    }
}

fn sync_parent(path: &Path) {
    if let Some(parent) = path.parent() {
        if let Ok(d) = fs::File::open(parent) {
            let _ = d.sync_all();
        }
    }
}

/// Creates `dir` (and parents) with mode 0700. Returns true if it exists.
fn create_private_dir(dir: &Path) -> bool {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir).is_ok() || dir.is_dir()
}

/// Writes a journal file, readable only by the owner, without following a
/// symlink at `path`.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    if is_symlink(path) {
        bail!("`{}` is a symlink — refusing to write", path.display());
    }
    let _ = fs::remove_file(path);
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut fh = opts.open(path)?;
    fh.write_all(bytes)?;
    fh.sync_all()?;
    Ok(())
}

/// An exclusive advisory lock on `.codeline/lock`, held for a commit. When
/// `.codeline` is unusable the commit proceeds unlocked.
struct RepoLock(Option<fs::File>);

impl RepoLock {
    fn acquire(root: &Path) -> Result<RepoLock> {
        let base = lock_root(root).join(".codeline");
        if fs::symlink_metadata(&base).is_err() {
            create_private_dir(&base);
        }
        let usable = fs::symlink_metadata(&base).map_or(false, |m| m.is_dir() && !m.file_type().is_symlink());
        if !usable {
            return Ok(RepoLock(None));
        }
        if is_symlink(&base.join("lock")) {
            bail!("`.codeline/lock` is a symlink — refusing to write");
        }
        let fh = fs::OpenOptions::new().create(true).truncate(false).write(true).open(base.join("lock"))?;
        fh.lock().map_err(|e| anyhow!("cannot lock the repository for writing: {e}"))?;
        Ok(RepoLock(Some(fh)))
    }
}

impl Drop for RepoLock {
    fn drop(&mut self) {
        if let Some(f) = &self.0 {
            let _ = f.unlock();
        }
    }
}

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex8(b: &[u8; 8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// A unified diff of `before` → `after` for one file: the changed block
/// (common leading and trailing lines trimmed) with up to 3 lines of context.
pub fn unified_diff(file: &str, before: Option<&[u8]>, after: Option<&[u8]>) -> String {
    let a = before.map(String::from_utf8_lossy).unwrap_or_default();
    let b = after.map(String::from_utf8_lossy).unwrap_or_default();
    let al: Vec<&str> = a.lines().collect();
    let bl: Vec<&str> = b.lines().collect();
    let mut pre = 0;
    while pre < al.len() && pre < bl.len() && al[pre] == bl[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < al.len() - pre && suf < bl.len() - pre && al[al.len() - 1 - suf] == bl[bl.len() - 1 - suf] {
        suf += 1;
    }
    let ctx = 3;
    let start = pre.saturating_sub(ctx);
    let a_end = (al.len() - suf + ctx).min(al.len());
    let b_end = (bl.len() - suf + ctx).min(bl.len());
    let mut out = format!(
        "--- a/{file}{}\n+++ b/{file}{}\n@@ -{},{} +{},{} @@\n",
        if before.is_none() { " (new file)" } else { "" },
        if after.is_none() { " (deleted)" } else { "" },
        start + 1,
        a_end - start,
        start + 1,
        b_end - start
    );
    for l in &al[start..pre] {
        out.push_str(&format!(" {l}\n"));
    }
    for l in &al[pre..al.len() - suf] {
        out.push_str(&format!("-{l}\n"));
    }
    for l in &bl[pre..bl.len() - suf] {
        out.push_str(&format!("+{l}\n"));
    }
    for l in &al[al.len() - suf..a_end] {
        out.push_str(&format!(" {l}\n"));
    }
    out
}

/// Removes `.<name>.<random>.codeline-tmp` files next to `rel`.
fn remove_stale_temps(root: &Path, rel: &str) {
    let Ok(path) = safe_path(root, rel) else { return };
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return };
    let prefix = format!(".{}.", name.to_string_lossy());
    for e in fs::read_dir(parent).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if n.starts_with(&prefix) && n.ends_with(".codeline-tmp") && e.file_type().map_or(false, |t| t.is_file()) {
            let _ = fs::remove_file(e.path());
        }
    }
}
