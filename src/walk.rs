//! File discovery.
//!
//! Uses the `ignore` crate (ripgrep's walker) so we get `.gitignore`,
//! `.ignore`, hidden-file, and global-gitignore handling for free, in parallel.
//! We only surface files whose extension a language in the registry recognises,
//! and we cap file size so a checked-in minified bundle or generated blob can't
//! stall a worker.

use std::path::{Path, PathBuf};

use ignore::WalkBuilder;

use crate::lang;

/// Skip files larger than this (bytes). Real source is essentially never this
/// big; anything larger is generated/minified and not worth parsing.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB

/// A file we intend to index, with its repo-relative, forward-slashed path and
/// the stat data the mtime fast-path compares against.
pub struct Discovered {
    pub abs_path: PathBuf,
    pub rel_path: String,
    /// Modification time in nanos since epoch (0 when unavailable).
    pub mtime_ns: i128,
    pub size: u64,
}

/// Walk `root`, returning every indexable file. Respects ignore files.
pub fn walk(root: &Path) -> Vec<Discovered> {
    let mut out = Vec::new();

    let walker = WalkBuilder::new(root)
        .standard_filters(true) // .gitignore, .ignore, hidden, parents
        .git_global(true)
        // Honor .gitignore even when the directory isn't a git repo yet —
        // otherwise a fresh project's target//node_modules would get indexed.
        .require_git(false)
        .build();

    for entry in walker.flatten() {
        let path = entry.path();

        // Directories and symlinks-to-dirs: skip; the walker descends anyway.
        if !entry.file_type().map_or(false, |t| t.is_file()) {
            continue;
        }
        if lang::detect(path).is_none() {
            continue;
        }
        let (mtime_ns, size) = match entry.metadata() {
            Ok(meta) => {
                if meta.len() > MAX_FILE_BYTES {
                    continue;
                }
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

/// Repo-relative path with forward slashes, so ids are identical on Windows and
/// Unix. This normalization is load-bearing: `SymbolId`s embed the path.
pub fn rel_path(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}
