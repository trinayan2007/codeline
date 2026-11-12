//! Thin wrapper over a Tree-sitter parser.
//!
//! Kept deliberately small: parsing is just "source + grammar → syntax tree."
//! All the interesting work (turning the tree into symbols) lives in
//! `extract.rs`, which owns the tree and source together to keep node lifetimes
//! local. A parser is not `Send`, so we construct one per parse call; that is
//! cheap next to the parse itself and lets `rayon` fan files out freely.

use tree_sitter::{Parser, Tree};

use crate::lang::Lang;

/// Parse `source` with `lang`'s grammar. Returns `None` only if Tree-sitter
/// fails to initialise the language (a build/version mismatch, not a syntax
/// error — Tree-sitter always produces a tree, error nodes and all).
pub fn parse(lang: &Lang, source: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    parser.parse(source, None)
}
