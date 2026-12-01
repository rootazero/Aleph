//! Pure algorithms for one partition of the notes graph.

mod community;
mod insights;
mod minhash;
mod relevance;
#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};

#[cfg(test)]
use aleph_graph_provider_ipc::GraphEdge;
use aleph_graph_provider_ipc::{GraphDerivedRows, GraphNode, GraphSnapshot, CO_RECALLED_RELATION};
use relevance::{all_related, SignalWeights};

#[derive(Debug, Clone)]
pub struct EdgeMeta {
    pub rel_type: Option<String>,
    pub confidence: f32,
}

/// Derived adjacency + lookup, shared by all three algorithms. Built once.
pub struct GraphIndex<'a> {
    pub nodes: &'a [GraphNode],
    #[cfg(test)]
    idx_of: HashMap<&'a str, usize>,
    /// Undirected, deduped adjacency by node index.
    pub adj: Vec<HashSet<usize>>,
    /// Directed out-edges by node index, with per-target metadata. Read by
    /// `edge_confidence` to weight the direct-link relevance signal.
    pub out: Vec<HashMap<usize, EdgeMeta>>,
    /// Source-set per node index (from `source_notes`).
    pub sources: Vec<HashSet<&'a str>>,
    /// Inverted index `source_ref -> node indices citing it`. Two uses in the
    /// relevance pass: (1) gather source-sharing candidates in O(postings)
    /// instead of an O(N) per-seed scan, turning `all_related` from O(N²) into
    /// O(E); (2) supply each source's document frequency for IDF-damped
    /// source-overlap weighting (rare sources connect more strongly).
    source_postings: HashMap<&'a str, Vec<usize>>,
}

impl<'a> GraphIndex<'a> {
    #[must_use]
    pub fn build(snap: &'a GraphSnapshot) -> Self {
        let mut idx_of = HashMap::with_capacity(snap.nodes.len());
        for (i, n) in snap.nodes.iter().enumerate() {
            idx_of.insert(n.path.as_str(), i);
        }
        let mut adj = vec![HashSet::new(); snap.nodes.len()];
        let mut out: Vec<HashMap<usize, EdgeMeta>> = vec![HashMap::new(); snap.nodes.len()];
        for e in &snap.edges {
            if let (Some(&a), Some(&b)) = (idx_of.get(e.from.as_str()), idx_of.get(e.to.as_str())) {
                if a != b {
                    adj[a].insert(b);
                    adj[b].insert(a);
                    let meta = EdgeMeta {
                        rel_type: e.rel_type.clone(),
                        confidence: e.confidence,
                    };
                    // Keep the strongest if a pair appears twice.
                    out[a]
                        .entry(b)
                        .and_modify(|m| {
                            if meta.confidence > m.confidence {
                                *m = meta.clone();
                            }
                        })
                        .or_insert(meta);
                }
            }
        }
        let sources: Vec<HashSet<&str>> = snap
            .nodes
            .iter()
            .map(|n| n.sources.iter().map(String::as_str).collect::<HashSet<_>>())
            .collect();
        // Invert the note→source map once so the relevance pass never rescans
        // all nodes to find source-sharers.
        let mut source_postings: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, set) in sources.iter().enumerate() {
            for &s in set {
                source_postings.entry(s).or_default().push(i);
            }
        }
        Self {
            nodes: &snap.nodes,
            #[cfg(test)]
            idx_of,
            adj,
            out,
            sources,
            source_postings,
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    #[must_use]
    pub fn degree(&self, i: usize) -> usize {
        self.adj[i].len()
    }
    #[cfg(test)]
    #[must_use]
    pub fn index_of(&self, path: &str) -> Option<usize> {
        self.idx_of.get(path).copied()
    }

    /// Document frequency of a source: how many notes cite it. Used to damp the
    /// source-overlap signal — a source shared by many notes is a weak link.
    #[must_use]
    pub fn source_df(&self, source: &str) -> usize {
        self.source_postings.get(source).map_or(0, Vec::len)
    }

    /// Node indices sharing ≥1 source with `seed` (excluding `seed` itself),
    /// gathered from the inverted index. O(sum of posting lengths over the
    /// seed's sources), not O(N).
    #[must_use]
    pub fn source_sharers(&self, seed: usize) -> HashSet<usize> {
        let mut result = HashSet::new();
        for &s in &self.sources[seed] {
            if let Some(posting) = self.source_postings.get(s) {
                for &i in posting {
                    if i != seed {
                        result.insert(i);
                    }
                }
            }
        }
        result
    }

    /// Directed edge confidence from `a` to `b`, split by edge class:
    /// `co_recall = true` matches only behavioral `co_recalled` edges,
    /// `false` only semantic ones (wikilinks / typed relations).
    fn directed_confidence(&self, a: usize, b: usize, co_recall: bool) -> f32 {
        self.out[a].get(&b).map_or(0.0, |m| {
            let is_co = m.rel_type.as_deref() == Some(CO_RECALLED_RELATION);
            if is_co == co_recall {
                m.confidence
            } else {
                0.0
            }
        })
    }

    /// Confidence of the strongest **semantic** edge between `a` and `b` in
    /// either direction; 0.0 if unconnected. Behavioral `co_recalled` edges
    /// are excluded — they feed [`Self::co_recall_confidence`] instead, so
    /// the direct-link signal stays purely semantic.
    #[must_use]
    pub fn edge_confidence(&self, a: usize, b: usize) -> f32 {
        self.directed_confidence(a, b, false)
            .max(self.directed_confidence(b, a, false))
    }

    /// Confidence of the strongest behavioral `co_recalled` edge between `a`
    /// and `b` in either direction; 0.0 if the pair was never co-recalled.
    /// Fifth relevance signal alongside the four semantic/structural ones.
    #[must_use]
    pub fn co_recall_confidence(&self, a: usize, b: usize) -> f32 {
        self.directed_confidence(a, b, true)
            .max(self.directed_confidence(b, a, true))
    }
}

pub(crate) fn recompute(request: &aleph_graph_provider_ipc::RecomputeRequest) -> GraphDerivedRows {
    let mut derived = compute(&request.graph);
    if request.graph.nodes.len() >= 2 && request.documents.len() >= 2 {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
        let lexical = minhash::similarity_edges(&request.documents, 0.82, 8, threads);
        derived.related = merge_related(derived.related, lexical);
    }
    derived
}

/// Pure: build the index, detect communities + insights, and shape the rows
/// for materialization. No LLM, no IO.
fn compute(snap: &GraphSnapshot) -> GraphDerivedRows {
    let g = GraphIndex::build(snap);
    if g.len() < 2 {
        return GraphDerivedRows {
            communities: vec![],
            insights: vec![],
            related: vec![],
        };
    }
    let com = community::detect(&g);
    let ins = insights::detect(&g, &com);

    // 5-signal relatedness: materialize each node's top-K scored peers, flattened
    // into `(seed, peer, score)` rows with scoped worker threads.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let related_rows: Vec<(String, String, f32)> =
        all_related(&g, &SignalWeights::default(), 8, threads)
            .into_iter()
            .flat_map(|(seed, peers)| {
                peers.into_iter().map(move |(p, s)| {
                    // rust-doctor-disable-next-line excessive-clone
                    (seed.clone(), p, s)
                })
            })
            .collect();

    let cache = (0..g.len())
        .map(|i| {
            let cid = com.of_node[i];
            // rust-doctor-disable-next-line excessive-clone
            (g.nodes[i].path.clone(), cid, com.cohesion[cid], g.degree(i))
        })
        .collect();

    // Serialize insights to JSON rows (one row per kind).
    let insights_rows = vec![
        (
            "isolated".to_string(),
            serde_json::to_string(&ins.isolated).unwrap_or_else(|_| "[]".into()),
        ),
        (
            "sparse".to_string(),
            serde_json::to_string(
                &ins.sparse_communities
                    .iter()
                    .map(|s| {
                        serde_json::json!({
                            "community_id": s.community_id,
                            "size": s.size,
                            "cohesion": s.cohesion,
                            "exemplar": s.exemplar,
                        })
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".into()),
        ),
        (
            "bridge".to_string(),
            serde_json::to_string(&ins.bridges).unwrap_or_else(|_| "[]".into()),
        ),
        (
            "surprising".to_string(),
            serde_json::to_string(
                &ins.surprising
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "from": e.from,
                            "to": e.to,
                            "score": e.score,
                        })
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap_or_else(|_| "[]".into()),
        ),
    ];

    GraphDerivedRows {
        communities: cache,
        insights: insights_rows,
        related: related_rows,
    }
}

/// Merge two `(seed, peer, score)` edge lists, deduped by `(seed, peer)` keeping
/// the max score (explicit/5-signal edges beat lexical-similarity edges on ties).
fn merge_related(
    a: Vec<(String, String, f32)>,
    b: Vec<(String, String, f32)>,
) -> Vec<(String, String, f32)> {
    use std::collections::HashMap;
    let mut best: HashMap<(String, String), f32> = HashMap::new();
    for (s, p, sc) in a.into_iter().chain(b) {
        best.entry((s, p))
            .and_modify(|e| {
                if sc > *e {
                    *e = sc;
                }
            })
            .or_insert(sc);
    }
    let mut out: Vec<(String, String, f32)> =
        best.into_iter().map(|((s, p), sc)| (s, p, sc)).collect();
    out.sort_by(|x, y| x.0.cmp(&y.0).then_with(|| x.1.cmp(&y.1)));
    out
}

#[cfg(test)]
mod materialization_tests {
    use super::*;
    use aleph_graph_provider_ipc::{GraphEdge, GraphNode, GraphSnapshot};

    #[test]
    fn merge_related_keeps_max_per_pair() {
        let four_signal = vec![("a".to_string(), "b".to_string(), 4.0)];
        let minhash = vec![
            ("a".to_string(), "b".to_string(), 2.5), // same pair, lower → dropped
            ("a".to_string(), "c".to_string(), 2.5), // new pair → kept
        ];
        let merged = merge_related(four_signal, minhash);
        let ab = merged
            .iter()
            .find(|(s, p, _)| s == "a" && p == "b")
            .unwrap();
        assert!((ab.2 - 4.0).abs() < 1e-6, "max score wins");
        assert!(merged.iter().any(|(s, p, _)| s == "a" && p == "c"));
    }

    #[test]
    fn compute_empty_graph_yields_nothing() {
        let c = compute(&GraphSnapshot::default());

        assert!(c.communities.is_empty());
        assert!(c.insights.is_empty());
        assert!(c.related.is_empty());
    }

    #[test]
    fn compute_emits_one_cache_row_per_node_and_four_insight_kinds() {
        let node = |p: &str| GraphNode {
            path: p.into(),
            category: "x".into(),
            sources: vec![],
        };
        let snap = GraphSnapshot {
            nodes: vec![node("g/a"), node("g/b"), node("g/c")],
            edges: vec![GraphEdge {
                from: "g/a".into(),
                to: "g/b".into(),
                rel_type: None,
                confidence: 1.0,
            }],
        };
        let c = compute(&snap);

        assert_eq!(c.communities.len(), 3);
        // Exactly four insight kinds, in order.
        let kinds: Vec<&str> = c.insights.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(kinds, vec!["isolated", "sparse", "bridge", "surprising"]);
        // The directly-linked a—b pair yields scored relatedness edges in both
        // directions; the isolated c contributes none.
        assert!(
            !c.related.is_empty(),
            "connected graph must materialize relatedness edges"
        );
        assert!(
            c.related
                .iter()
                .any(|(seed, peer, score)| seed == "g/a" && peer == "g/b" && *score > 0.0),
            "expected a scored g/a -> g/b related edge, got: {:?}",
            c.related
        );
    }
}
