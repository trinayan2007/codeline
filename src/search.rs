//! Lexical-semantic search: BM25 over identifier-aware tokens.
//!
//! The tokenizer splits `camelCase`, `PascalCase`, `snake_case`, and
//! `kebab-case` into words, so `getUserById` matches the query "user".
//!
//! Scoring is Okapi BM25 (k1 = 1.2, b = 0.75). Name tokens count 3×.
//! Ties break on symbol id.

use std::collections::HashMap;

use crate::graph::Graph;
use crate::types::SymbolId;

const K1: f32 = 1.2;
const B: f32 = 0.75;
/// Only the first `MAX_BODY_CHARS` characters of a body are indexed.
const MAX_BODY_CHARS: usize = 4000;
const NAME_WEIGHT: u32 = 3;

pub struct SearchIndex {
    /// Root digest of the file set this index was built from.
    pub built_from: [u8; 32],
    docs: Vec<DocMeta>,
    postings: HashMap<String, Vec<(u32, u32)>>, // token → [(doc, tf)]
    avg_len: f32,
}

struct DocMeta {
    id: SymbolId,
    len: u32,
}

impl SearchIndex {
    pub fn build(graph: &Graph, built_from: [u8; 32]) -> SearchIndex {
        let mut nodes: Vec<_> = graph.nodes().collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id)); // doc ids deterministic

        let mut docs = Vec::with_capacity(nodes.len());
        let mut postings: HashMap<String, Vec<(u32, u32)>> = HashMap::new();
        let mut total_len: u64 = 0;

        for (doc_idx, node) in nodes.iter().enumerate() {
            let mut tf: HashMap<String, u32> = HashMap::new();
            for tok in tokenize(&node.name) {
                *tf.entry(tok).or_default() += NAME_WEIGHT;
            }
            for tok in tokenize(&node.signature) {
                *tf.entry(tok).or_default() += 1;
            }
            let body_head: String = node.body.chars().take(MAX_BODY_CHARS).collect();
            for tok in tokenize(&body_head) {
                *tf.entry(tok).or_default() += 1;
            }

            let len: u32 = tf.values().sum();
            total_len += len as u64;
            for (tok, count) in tf {
                postings.entry(tok).or_default().push((doc_idx as u32, count));
            }
            docs.push(DocMeta { id: node.id.clone(), len });
        }

        let avg_len = if docs.is_empty() {
            1.0
        } else {
            total_len as f32 / docs.len() as f32
        };
        SearchIndex { built_from, docs, postings, avg_len }
    }

    /// Top-`k` documents for a free-text query, scored by BM25.
    pub fn query(&self, q: &str, k: usize) -> Vec<(SymbolId, f32)> {
        let n = self.docs.len() as f32;
        if n == 0.0 {
            return Vec::new();
        }
        let mut scores: HashMap<u32, f32> = HashMap::new();
        for tok in tokenize(q) {
            let Some(list) = self.postings.get(&tok) else { continue };
            let df = list.len() as f32;
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            for &(doc, tf) in list {
                let dl = self.docs[doc as usize].len as f32;
                let tf = tf as f32;
                let s = idf * tf * (K1 + 1.0) / (tf + K1 * (1.0 - B + B * dl / self.avg_len));
                *scores.entry(doc).or_default() += s;
            }
        }
        let mut ranked: Vec<(u32, f32)> = scores.into_iter().collect();
        ranked.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| self.docs[a.0 as usize].id.cmp(&self.docs[b.0 as usize].id))
        });
        ranked
            .into_iter()
            .take(k)
            .map(|(doc, score)| (self.docs[doc as usize].id.clone(), score))
            .collect()
    }
}

/// Identifier-aware tokenizer: split on non-alphanumerics and on lowercase→
/// uppercase boundaries; lowercase; drop single letters (tokens containing a
/// digit are kept). `getUserById` → [get, user, by, id]; `HTTP2Server` →
/// [http2server].
pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev: Option<char> = None;

    let flush = |cur: &mut String, out: &mut Vec<String>| {
        if cur.len() >= 2 || cur.chars().any(|c| c.is_numeric()) {
            out.push(std::mem::take(cur));
        } else {
            cur.clear();
        }
    };

    for c in text.chars() {
        if !c.is_alphanumeric() {
            flush(&mut cur, &mut out);
            prev = None;
            continue;
        }
        // Letter/digit transitions do not split: `x2` and `http2` stay whole.
        let boundary = matches!(prev, Some(p) if p.is_lowercase() && c.is_uppercase());
        if boundary {
            flush(&mut cur, &mut out);
        }
        cur.extend(c.to_lowercase());
        prev = Some(c);
    }
    flush(&mut cur, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenizer_splits_identifier_styles() {
        assert_eq!(tokenize("getUserById"), vec!["get", "user", "by", "id"]);
        assert_eq!(tokenize("snake_case_name"), vec!["snake", "case", "name"]);
        assert_eq!(tokenize("kebab-case-x2"), vec!["kebab", "case", "x2"]);
        assert_eq!(tokenize("HTTPServer"), vec!["httpserver"]); // all-caps runs stay
    }
}
