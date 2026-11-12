//! Sharingan — a write-through code intelligence engine.
//!
//! This crate is the **indexing core**: it turns a repository into a graph of
//! stable, code-bearing symbol nodes. See `ARCHITECTURE.md` for the full design
//! and the thesis (make the index the editing surface so it can't go stale).
//!
//! Public surface:
//! ```no_run
//! use sharingan::Index;
//! let index = Index::build(std::path::Path::new(".")).unwrap();
//! println!("{} symbols", index.graph.node_count());
//! for hit in index.graph.impact("src/lib.rs#fn:main", 3) {
//!     println!("[d{} c{:.2}] {}", hit.depth, hit.confidence, hit.id);
//! }
//! ```

pub mod extract;
pub mod graph;
pub mod hashing;
pub mod identity;
pub mod lang;
pub mod mask;
pub mod mcp;
pub mod parse;
pub mod pipeline;
pub mod resolve;
pub mod search;
pub mod store;
pub mod types;
pub mod walk;
pub mod web_server;


pub use graph::{Context, Graph, ImpactHit};
pub use mask::Mask;
pub use pipeline::Index;
pub use types::{Edge, EdgeKind, Node, Span, SymbolId, SymbolKind};
