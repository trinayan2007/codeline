//! The in-memory property graph and the queries agents actually ask of it.
//!
//! Storage is intentionally simple (HashMaps + an edge vector with adjacency
//! indexes). It sits behind this API on purpose: swapping in an on-disk store
//! (redb / a KuzuDB-style engine) later is an implementation change, not an
//! interface one. The write layer will also live behind this API — `add_node` /
//! `remove_file` are already the primitives an `apply_edit` would call.

use std::collections::{HashMap, HashSet};

use serde::Serialize;

use crate::types::{Edge, EdgeKind, Node, SymbolId};

#[derive(Default)]
pub struct Graph {
    nodes: HashMap<SymbolId, Node>,
    edges: Vec<Edge>,
    /// symbol → indexes into `edges` where it is the source.
    out_adj: HashMap<SymbolId, Vec<usize>>,
    /// symbol → indexes into `edges` where it is the target.
    in_adj: HashMap<SymbolId, Vec<usize>>,
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_node(&mut self, node: Node) {
        self.nodes.insert(node.id.clone(), node);
    }

    /// Adjacency is rebuilt in bulk via `reindex`; callers add all edges then
    /// reindex once. (Cheaper than maintaining adjacency per insert during a
    /// full build.)
    pub fn add_edge(&mut self, edge: Edge) {
        self.edges.push(edge);
    }

    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }

    pub fn nodes(&self) -> impl Iterator<Item = &Node> {
        self.nodes.values()
    }

    pub fn edges(&self) -> impl Iterator<Item = &Edge> {
        self.edges.iter()
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }

    /// Keep only edges matching a predicate. Used to drop all CALLS edges before
    /// re-resolving during an incremental update.
    pub fn retain_edges<F: Fn(&Edge) -> bool>(&mut self, keep: F) {
        self.edges.retain(|e| keep(e));
    }

    /// Remove every node belonging to `file` and any edge touching them.
    /// The first half of an incremental re-index of that file.
    pub fn remove_file(&mut self, file: &str) {
        let removed: HashSet<SymbolId> = self
            .nodes
            .values()
            .filter(|n| n.file == file)
            .map(|n| n.id.clone())
            .collect();
        self.nodes.retain(|_, n| n.file != file);
        self.edges
            .retain(|e| !removed.contains(&e.from) && !removed.contains(&e.to));
    }

    /// Rebuild adjacency indexes from the edge list. Call after any bulk change.
    pub fn reindex(&mut self) {
        self.out_adj.clear();
        self.in_adj.clear();
        for (i, e) in self.edges.iter().enumerate() {
            self.out_adj.entry(e.from.clone()).or_default().push(i);
            self.in_adj.entry(e.to.clone()).or_default().push(i);
        }
    }

    pub fn out_edges(&self, id: &str) -> Vec<&Edge> {
        self.out_adj
            .get(id)
            .map(|v| v.iter().map(|&i| &self.edges[i]).collect())
            .unwrap_or_default()
    }

    pub fn in_edges(&self, id: &str) -> Vec<&Edge> {
        self.in_adj
            .get(id)
            .map(|v| v.iter().map(|&i| &self.edges[i]).collect())
            .unwrap_or_default()
    }

    /// Blast radius v2: everything that may be affected by changing `id`, in
    /// one call — the primitive that saves an agent ten query round-trips.
    ///
    /// Two upgrades over plain reverse-BFS on CALLS:
    ///
    ///  * **Dispatch-aware.** OVERRIDES edges are traversed both ways: changing
    ///    `Dog.speak` affects callers of `Animal.speak` (their call may
    ///    dispatch to the changed override), and changing `Animal.speak`
    ///    affects everything overriding it. Name-only tools miss this entirely.
    ///  * **Confidence-carrying.** Each hit reports the best worst-edge
    ///    confidence over all discovered paths (widest-path search), so an
    ///    agent can filter to "only what's ≥0.8 certain to be affected"
    ///    instead of drowning in speculative hits.
    ///
    /// Results are sorted by (depth, id) — deterministic and diffable.
    pub fn impact(&self, id: &str, max_depth: u32) -> Vec<ImpactHit> {
        use std::cmp::Reverse;
        use std::collections::BinaryHeap;

        // Widest-path Dijkstra: maximize the minimum edge confidence.
        // Confidence is scaled to integer milli-units for a total order.
        let mut best: HashMap<SymbolId, (u32, u32)> = HashMap::new(); // id → (conf_milli, depth)
        let mut heap: BinaryHeap<(u32, Reverse<u32>, SymbolId)> = BinaryHeap::new();
        heap.push((1000, Reverse(0), id.to_string()));

        while let Some((conf, Reverse(depth), cur)) = heap.pop() {
            match best.get(&cur) {
                Some(&(c, d)) if c > conf || (c == conf && d <= depth) => continue,
                _ => {}
            }
            best.insert(cur.clone(), (conf, depth));
            if depth == max_depth {
                continue;
            }
            for (next, edge_conf) in self.affected_neighbors(&cur) {
                let nconf = conf.min((edge_conf * 1000.0) as u32);
                let ndepth = depth + 1;
                let better = match best.get(&next) {
                    Some(&(c, d)) => nconf > c || (nconf == c && ndepth < d),
                    None => true,
                };
                if better {
                    heap.push((nconf, Reverse(ndepth), next));
                }
            }
        }

        let mut out: Vec<ImpactHit> = best
            .into_iter()
            .filter(|(hit_id, _)| hit_id != id)
            .map(|(hit_id, (conf, depth))| ImpactHit {
                id: hit_id,
                depth,
                confidence: conf as f32 / 1000.0,
            })
            .collect();
        out.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.id.cmp(&b.id)));
        out
    }

    /// Who is one hop "upstream" in the may-be-affected sense: direct callers,
    /// plus both directions of OVERRIDES (dynamic dispatch aliasing).
    fn affected_neighbors(&self, id: &str) -> Vec<(SymbolId, f32)> {
        let mut out = Vec::new();
        for e in self.in_edges(id) {
            match e.kind {
                EdgeKind::Calls | EdgeKind::Overrides => {
                    out.push((e.from.clone(), e.confidence))
                }
                _ => {}
            }
        }
        for e in self.out_edges(id) {
            if e.kind == EdgeKind::Overrides {
                out.push((e.to.clone(), e.confidence));
            }
        }
        out
    }

    /// 360° view of one symbol: what it is, what it calls, who calls it, what
    /// it contains, and its inheritance relations. One compact payload — an
    /// agent should never need a second query to understand a symbol's place.
    pub fn context(&self, id: &str) -> Option<Context<'_>> {
        let node = self.nodes.get(id)?;
        let outgoing = self.out_edges(id);
        let incoming = self.in_edges(id);
        let out_kind = |k: EdgeKind| -> Vec<&Edge> {
            outgoing.iter().copied().filter(|e| e.kind == k).collect()
        };
        let in_kind = |k: EdgeKind| -> Vec<&Edge> {
            incoming.iter().copied().filter(|e| e.kind == k).collect()
        };
        Some(Context {
            node,
            calls: out_kind(EdgeKind::Calls),
            called_by: in_kind(EdgeKind::Calls),
            contains: out_kind(EdgeKind::Contains),
            extends: outgoing
                .iter()
                .copied()
                .filter(|e| matches!(e.kind, EdgeKind::Extends | EdgeKind::Implements))
                .collect(),
            extended_by: incoming
                .iter()
                .copied()
                .filter(|e| matches!(e.kind, EdgeKind::Extends | EdgeKind::Implements))
                .collect(),
            overrides: out_kind(EdgeKind::Overrides),
            overridden_by: in_kind(EdgeKind::Overrides),
        })
    }
}

/// A compact, serializable neighborhood around one symbol.
#[derive(Serialize)]
pub struct Context<'a> {
    pub node: &'a Node,
    pub calls: Vec<&'a Edge>,
    pub called_by: Vec<&'a Edge>,
    pub contains: Vec<&'a Edge>,
    pub extends: Vec<&'a Edge>,
    pub extended_by: Vec<&'a Edge>,
    pub overrides: Vec<&'a Edge>,
    pub overridden_by: Vec<&'a Edge>,
}

/// One entry in a blast radius: how far away, and how sure we are the path
/// there is real (the weakest edge along the strongest path).
#[derive(Debug, Clone, Serialize)]
pub struct ImpactHit {
    pub id: SymbolId,
    pub depth: u32,
    pub confidence: f32,
}
