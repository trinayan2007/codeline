//! Codeline: a code intelligence engine.
//!
//! Indexes a repository into a graph of symbol nodes with stable ids, and
//! serves it over MCP and a web UI. See `ARCHITECTURE.md` for the design.
//!
//! Example:
//! ```no_run
//! use codeline::Index;
//! let index = Index::build(std::path::Path::new(".")).unwrap();
//! println!("{} symbols", index.graph.node_count());
//! for hit in index.graph.impact("src/lib.rs#fn:main", 3) {
//!     println!("[d{}] {}", hit.depth, hit.id);
//! }
//! ```

pub mod arity;
pub mod extract;
pub mod graph;
pub mod hashing;
pub mod identity;
pub mod lang;
pub mod mask;
pub mod mcp;
pub mod netguard;
pub mod parse;
pub mod pipeline;
pub mod resolve;
pub mod search;
pub mod store;
pub mod text;
pub mod txn;
pub mod types;
pub mod usage;
pub mod walk;
pub mod web_server;


pub use graph::{Context, Graph, ImpactHit};
pub use mask::Mask;
pub use pipeline::Index;
pub use types::{Edge, EdgeKind, Node, Span, SymbolId, SymbolKind};
