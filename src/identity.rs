//! Stable symbol identity — the keystone of the whole design.
//!
//! An id is the symbol's *structural path*, never its bytes or its body:
//!
//! ```text
//!   src/auth/service.ts#class:AuthService/method:login
//!   └── file ──────────┘ └── scope segments (kind:name), '/'-joined ──┘
//! ```
//!
//! Why this exact shape:
//!   * Editing `login`'s body does not touch the path → **id is stable**, so
//!     every CALLS edge pointing at it survives the edit. This is the property
//!     read-only indexes cannot have.
//!   * Inserting code above it shifts every byte range but not the path → stable.
//!   * Renaming changes the path — deliberately. The write layer treats a rename
//!     as a remap, not a delete+add.
//!
//! Collisions (two same-named things in one scope — e.g. two arrow functions
//! bound to the same name, or overloads) are disambiguated with a `$n` suffix on
//! the colliding segment, assigned in document order so it is deterministic.

use crate::types::SymbolKind;

/// Separates the file path from the scope chain.
const FILE_SEP: char = '#';
/// Separates scope segments.
const SCOPE_SEP: char = '/';
/// Separates a segment's kind tag from its name.
const KIND_SEP: char = ':';

/// One step in a symbol's scope chain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub kind: SymbolKind,
    pub name: String,
}

/// Build an id from a file path and its (already disambiguated) scope chain.
///
/// The scope chain is outermost-first: `[Class:AuthService, Method:login]`.
pub fn make_id(file: &str, scope: &[Segment]) -> String {
    let mut s = String::with_capacity(file.len() + scope.len() * 16);
    s.push_str(file);
    s.push(FILE_SEP);
    for (i, seg) in scope.iter().enumerate() {
        if i > 0 {
            s.push(SCOPE_SEP);
        }
        s.push_str(seg.kind.tag());
        s.push(KIND_SEP);
        s.push_str(&seg.name);
    }
    s
}

/// Return the id of the enclosing scope (drop the last segment), if any.
/// `src/a.ts#class:A/method:b` → `src/a.ts#class:A`.
pub fn parent_of(id: &str) -> Option<&str> {
    let (file, chain) = id.split_once(FILE_SEP)?;
    let last = chain.rfind(SCOPE_SEP);
    match last {
        // has a '/', parent keeps everything before it
        Some(idx) => Some(&id[..file.len() + 1 + idx]),
        // single segment → parent is the file itself (no node for it here)
        None if chain.is_empty() => None,
        None => None,
    }
}

/// The file portion of an id.
pub fn file_of(id: &str) -> Option<&str> {
    id.split_once(FILE_SEP).map(|(f, _)| f)
}

/// Given a base name and the set of names already used *in this exact scope*,
/// return a unique name, appending `$1`, `$2`, ... only when needed.
///
/// `used` should be scoped to the parent — collisions only matter among
/// siblings, so unrelated same-named symbols elsewhere never get a suffix.
pub fn disambiguate(base: &str, used: &mut std::collections::HashSet<String>) -> String {
    if used.insert(base.to_string()) {
        return base.to_string();
    }
    let mut n = 1u32;
    loop {
        let cand = format!("{base}${n}");
        if used.insert(cand.clone()) {
            return cand;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(kind: SymbolKind, name: &str) -> Segment {
        Segment { kind, name: name.into() }
    }

    #[test]
    fn id_is_structural_path() {
        let scope = vec![
            seg(SymbolKind::Class, "AuthService"),
            seg(SymbolKind::Method, "login"),
        ];
        assert_eq!(
            make_id("src/auth/service.ts", &scope),
            "src/auth/service.ts#class:AuthService/method:login"
        );
    }

    #[test]
    fn parent_walks_up_one_level() {
        let id = "src/auth/service.ts#class:AuthService/method:login";
        assert_eq!(parent_of(id), Some("src/auth/service.ts#class:AuthService"));
    }

    #[test]
    fn collisions_get_suffixes_in_order() {
        let mut used = std::collections::HashSet::new();
        assert_eq!(disambiguate("handler", &mut used), "handler");
        assert_eq!(disambiguate("handler", &mut used), "handler$1");
        assert_eq!(disambiguate("handler", &mut used), "handler$2");
        assert_eq!(disambiguate("other", &mut used), "other");
    }
}
