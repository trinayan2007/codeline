//! Thin wrapper over a Tree-sitter parser: source + grammar → syntax tree.
//! Symbol extraction lives in `extract.rs`. A new parser is created per call,
//! so files can be parsed in parallel without sharing parser state.

use tree_sitter::{Parser, Tree};

use crate::lang::Lang;

/// Parse `source` with `lang`'s grammar. Returns `None` if the grammar fails to
/// load (an ABI version mismatch); syntax errors still yield a tree with error
/// nodes.
pub fn parse(lang: &Lang, source: &str) -> Option<Tree> {
    let mut parser = Parser::new();
    parser.set_language(&lang.language()).ok()?;
    parser.parse(source, None)
}
