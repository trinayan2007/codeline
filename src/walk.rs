//! File discovery.
//!
//! Walks the repo with the `ignore` crate, honoring `.gitignore`, `.ignore`,
//! hidden-file, and global-gitignore rules. Returns every file, not only those
//! with a grammar, with its size so callers can skip files over `MAX_FILE_BYTES`.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;


/// Codeline's per-repo state directory; never walked.
pub const STATE_DIR: &str = ".codeline";

/// Files larger than this (bytes) are not read: they get a File node with no
/// content.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB

/// A discovered file: absolute path, repo-relative forward-slashed path, and
/// stat data used to skip unchanged files on refresh.
pub struct Discovered {
    pub abs_path: PathBuf,
    pub rel_path: String,
    /// Modification time in nanos since epoch (0 when unavailable).
    pub mtime_ns: i128,
    pub size: u64,
}

/// Walk `root` sequentially, returning every non-ignored regular file.
pub fn walk(root: &Path) -> Vec<Discovered> {
    let mut out = Vec::new();

    let walker = WalkBuilder::new(root)
        .standard_filters(true) // .gitignore, .ignore, hidden, parents
        .git_global(true)
        // Apply .gitignore even when the directory is not a git repository.
        .require_git(false)
        // Never index Codeline's own state (snapshot, usage log), even if a
        // repo's ignore rules would let hidden files through.
        .filter_entry(|e| e.file_name() != STATE_DIR)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();

        // Only regular files; the walker descends into directories itself.
        if !entry.file_type().map_or(false, |t| t.is_file()) {
            continue;
        }
        // Skip temp files from Codeline's atomic writes.
        if path.extension().map_or(false, |e| e == "codeline-tmp") {
            continue;
        }
        let (mtime_ns, size) = match entry.metadata() {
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
        };

        out.push(Discovered {
            abs_path: path.to_path_buf(),
            rel_path: rel_path(root, path),
            mtime_ns,
            size,
        });
    }

    out
}

/// Repo-relative path with forward slashes. `SymbolId`s embed this path, so it
/// must be identical on Windows and Unix.
pub fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

/// Directory names that hold vendored or generated code.
pub const VENDOR_DIRS: &[&str] = &[
    "node_modules", "vendor", "vendors", "third_party", "third-party", "bower_components",
    "dist", "bundles", "external", "extern",
];

/// Vendored or generated: under a vendor-style dir, a `.min.` file, or
/// minified content (average line over 300 bytes). Such files get a skeleton
/// node but are not parsed into symbols.
pub fn is_vendored(rel: &str, bytes: Option<&[u8]>) -> bool {
    if rel.split('/').any(|seg| VENDOR_DIRS.contains(&seg)) || rel.contains(".min.") {
        return true;
    }
    match bytes {
        Some(b) if b.len() > 2000 => {
            let lines = b.iter().filter(|&&c| c == b'\n').count() + 1;
            b.len() / lines > 300
        }
        _ => false,
    }
}
