//! Content hashing for change detection.
//!
//! blake3 digests per symbol body (`Node.content_hash`) and per file. Comparing
//! file digests against the previous run gives the set of files to re-parse.

use std::collections::BTreeMap;

/// Hash an arbitrary byte slice.
pub fn hash_bytes(bytes: &[u8]) -> [u8; 32] {
    blake3::hash(bytes).into()
}

/// A snapshot of every indexed file's content digest.
///
/// Sorted by path, so `root()` does not depend on walk order.
#[derive(Debug, Clone, Default)]
pub struct FileDigests {
    map: BTreeMap<String, [u8; 32]>,
}

impl FileDigests {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, path: String, digest: [u8; 32]) {
        self.map.insert(path, digest);
    }

    pub fn get(&self, path: &str) -> Option<&[u8; 32]> {
        self.map.get(path)
    }

    pub fn remove(&mut self, path: &str) {
        self.map.remove(path);
    }

    /// Diff a fresh set of digests against this one.
    ///
    /// Returns `(changed_or_added, deleted)` path lists.
    pub fn diff(&self, fresh: &FileDigests) -> (Vec<String>, Vec<String>) {
        let mut changed = Vec::new();
        for (path, digest) in &fresh.map {
            match self.map.get(path) {
                Some(old) if old == digest => {} // unchanged
                _ => changed.push(path.clone()),  // new or modified
            }
        }
        let deleted = self
            .map
            .keys()
            .filter(|p| !fresh.map.contains_key(*p))
            .cloned()
            .collect();
        (changed, deleted)
    }

    /// A single digest over all (path, digest) pairs.
    pub fn root(&self) -> [u8; 32] {
        let mut hasher = blake3::Hasher::new();
        for (path, digest) in &self.map {
            hasher.update(path.as_bytes());
            hasher.update(digest);
        }
        hasher.finalize().into()
    }

    /// All (path, digest) pairs, sorted by path — for snapshot persistence.
    pub fn entries(&self) -> Vec<(String, [u8; 32])> {
        self.map.iter().map(|(k, v)| (k.clone(), *v)).collect()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_detects_change_add_delete() {
        let mut old = FileDigests::new();
        old.insert("a.rs".into(), hash_bytes(b"one"));
        old.insert("b.rs".into(), hash_bytes(b"two"));

        let mut fresh = FileDigests::new();
        fresh.insert("a.rs".into(), hash_bytes(b"one-changed")); // changed
        fresh.insert("c.rs".into(), hash_bytes(b"three")); // added
        // b.rs missing → deleted

        let (changed, deleted) = old.diff(&fresh);
        assert!(changed.contains(&"a.rs".to_string()));
        assert!(changed.contains(&"c.rs".to_string()));
        assert_eq!(deleted, vec!["b.rs".to_string()]);
    }
}
