//! One-shot protocol for Core and the Memory Galaxy graph companion.

use std::collections::HashSet;
use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u16 = 1;
pub const REQUEST_LIMIT: usize = 32 * 1024 * 1024;
pub const RESPONSE_LIMIT: usize = 24 * 1024 * 1024;
pub const MAX_NODES: usize = 4096;
pub const MAX_EDGES: usize = 32_768;
pub const MAX_DOCUMENT_BYTES: usize = 128 * 1024;
pub const MAX_TOTAL_DOCUMENT_BYTES: usize = 12 * 1024 * 1024;
pub const CO_RECALLED_RELATION: &str = "co_recalled";
const MAX_TEXT_KEY: usize = 512;
const MAX_SOURCES_PER_NODE: usize = 32;
const MAX_RELATED_PER_NODE: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphNode {
    pub path: String,
    pub category: String,
    pub sources: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub rel_type: Option<String>,
    pub confidence: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphSnapshot {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GraphDerivedRows {
    pub communities: Vec<(String, usize, f32, usize)>,
    pub insights: Vec<(String, String)>,
    pub related: Vec<(String, String, f32)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobIdentity {
    pub generation: u64,
    pub request_id: u64,
    pub partition: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RecomputeRequest {
    pub identity: JobIdentity,
    pub graph: GraphSnapshot,
    pub documents: Vec<(String, String)>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RecomputeResponse {
    pub identity: JobIdentity,
    pub derived: GraphDerivedRows,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Packet<T> {
    pub version: u16,
    pub message: T,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Request {
    Handshake,
    Recompute(RecomputeRequest),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data", rename_all = "snake_case")]
pub enum Response {
    Handshake,
    Recomputed(RecomputeResponse),
}

pub fn frame_length(header: [u8; 4], limit: usize) -> io::Result<usize> {
    let length = u32::from_be_bytes(header) as usize;
    require(
        length > 0 && length <= limit,
        "graph IPC frame exceeds size bounds",
    )?;
    Ok(length)
}

pub fn encode_frame(message: impl Serialize, limit: usize) -> io::Result<Vec<u8>> {
    struct BoundedFrame {
        bytes: Vec<u8>,
        limit: usize,
    }
    impl Write for BoundedFrame {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            require(
                bytes.len() <= self.limit - (self.bytes.len() - 4),
                "graph IPC frame exceeds size bounds",
            )?;
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut frame = BoundedFrame {
        bytes: vec![0; 4],
        limit: limit.min(u32::MAX as usize),
    };
    serde_json::to_writer(
        &mut frame,
        &Packet {
            version: PROTOCOL_VERSION,
            message,
        },
    )?;
    let size = (frame.bytes.len() - 4) as u32;
    frame.bytes[..4].copy_from_slice(&size.to_be_bytes());
    Ok(frame.bytes)
}

pub fn decode_payload<T: for<'de> Deserialize<'de>>(payload: &[u8]) -> io::Result<T> {
    let packet: Packet<T> = serde_json::from_slice(payload)?;
    require(
        packet.version == PROTOCOL_VERSION,
        "unsupported graph IPC protocol",
    )?;
    Ok(packet.message)
}

pub fn read_frame<T: for<'de> Deserialize<'de>>(
    mut input: impl Read,
    limit: usize,
) -> io::Result<T> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let mut payload = vec![0; frame_length(header, limit)?];
    input.read_exact(&mut payload)?;
    require(
        input.read(&mut [0])? == 0,
        "unexpected data after graph IPC frame",
    )?;
    decode_payload(&payload)
}

#[cfg(test)]
mod tests;

fn require(valid: bool, reason: &'static str) -> io::Result<()> {
    if valid {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::InvalidData, reason))
    }
}

fn key(value: &str) -> bool {
    value.len() <= MAX_TEXT_KEY && !value.is_empty()
}

impl GraphSnapshot {
    pub fn validate(&self) -> io::Result<()> {
        require(
            self.nodes.len() <= MAX_NODES && self.edges.len() <= MAX_EDGES,
            "graph snapshot exceeds node or edge budget",
        )?;
        let mut paths = HashSet::with_capacity(self.nodes.len());
        for node in &self.nodes {
            require(
                key(&node.path) && key(&node.category) && paths.insert(node.path.as_str()),
                "invalid or duplicate graph node",
            )?;
            require(
                node.sources.len() <= MAX_SOURCES_PER_NODE
                    && node.sources.iter().all(|source| key(source)),
                "graph node exceeds source budget",
            )?;
        }
        require(
            self.edges.iter().all(|edge| {
                paths.contains(edge.from.as_str())
                    && paths.contains(edge.to.as_str())
                    && edge.rel_type.as_ref().is_none_or(|relation| key(relation))
                    && (0.0..=1.0).contains(&edge.confidence)
            }),
            "invalid graph edge",
        )
    }
}

impl RecomputeRequest {
    pub fn validate(&self) -> io::Result<()> {
        self.graph.validate()?;
        require(
            self.identity.generation > 0
                && self.identity.request_id > 0
                && key(&self.identity.partition),
            "invalid graph job identity",
        )?;
        let mut paths: HashSet<_> = self
            .graph
            .nodes
            .iter()
            .map(|node| node.path.as_str())
            .collect();
        let mut total = 0;
        for (path, content) in &self.documents {
            require(
                paths.remove(path.as_str()) && content.len() <= MAX_DOCUMENT_BYTES,
                "invalid or oversized graph document",
            )?;
            total += content.len();
            require(
                total <= MAX_TOTAL_DOCUMENT_BYTES,
                "graph documents exceed total byte budget",
            )?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct SparseInsight {
    community_id: usize,
    size: usize,
    cohesion: f32,
    exemplar: String,
}

#[derive(Deserialize)]
struct SurprisingInsight {
    from: String,
    to: String,
    score: f32,
}

impl RecomputeResponse {
    pub fn validate(&self, identity: &JobIdentity, graph: &GraphSnapshot) -> io::Result<()> {
        require(
            &self.identity == identity,
            "graph response identity mismatch",
        )?;
        let rows = &self.derived;
        let count = graph.nodes.len();
        if count < 2 {
            return require(
                rows.communities.is_empty() && rows.insights.is_empty() && rows.related.is_empty(),
                "nonempty result for small graph",
            );
        }
        require(
            rows.communities.len() == count
                && rows.insights.len() == 4
                && rows.related.len() <= count * MAX_RELATED_PER_NODE,
            "unexpected graph result shape",
        )?;
        let paths: HashSet<_> = graph.nodes.iter().map(|node| node.path.as_str()).collect();
        let mut remaining = paths.clone();
        for (path, community, cohesion, degree) in &rows.communities {
            require(
                remaining.remove(path.as_str())
                    && *community < count
                    && *degree < count
                    && (0.0..=1.0).contains(cohesion),
                "invalid graph community row",
            )?;
        }
        let mut insight_kinds = HashSet::new();
        for (kind, json) in &rows.insights {
            require(
                insight_kinds.insert(kind.as_str()),
                "duplicate graph insight kind",
            )?;
            let valid = match kind.as_str() {
                "isolated" | "bridge" => {
                    let nodes: Vec<String> = serde_json::from_str(json)?;
                    nodes.len() <= count && nodes.iter().all(|node| paths.contains(node.as_str()))
                }
                "sparse" => {
                    let communities: Vec<SparseInsight> = serde_json::from_str(json)?;
                    communities.len() <= count
                        && communities.iter().all(|row| {
                            row.community_id < count
                                && (3..=count).contains(&row.size)
                                && (0.0..=1.0).contains(&row.cohesion)
                                && paths.contains(row.exemplar.as_str())
                        })
                }
                "surprising" => {
                    let edges: Vec<SurprisingInsight> = serde_json::from_str(json)?;
                    edges.len() <= 20
                        && edges.iter().all(|edge| {
                            edge.from != edge.to
                                && paths.contains(edge.from.as_str())
                                && paths.contains(edge.to.as_str())
                                && (0.0..=3.0).contains(&edge.score)
                        })
                }
                _ => false,
            };
            require(valid, "invalid graph insight row")?;
        }
        let mut pairs = HashSet::new();
        let mut counts = std::collections::HashMap::new();
        for (from, to, score) in &rows.related {
            let from_count = counts.entry(from.as_str()).or_insert(0);
            *from_count += 1;
            // Covers the maximum source overlap and Adamic–Adar terms under the input budgets.
            require(
                from != to
                    && paths.contains(from.as_str())
                    && paths.contains(to.as_str())
                    && (0.0..=10_000.0).contains(score)
                    && pairs.insert((from, to))
                    && *from_count <= MAX_RELATED_PER_NODE,
                "invalid graph related row",
            )?;
        }
        Ok(())
    }
}
