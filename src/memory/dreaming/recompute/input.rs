use std::collections::HashSet;

use aleph_graph_provider_ipc::{GraphSnapshot, MAX_DOCUMENT_BYTES, MAX_TOTAL_DOCUMENT_BYTES};
use tokio::io::AsyncReadExt;

use crate::error::AlephError;
use crate::memory::notes::store::{note_content_path, NoteStore};

pub(super) async fn snapshot(
    partition: &str,
    store: &dyn NoteStore,
) -> Result<GraphSnapshot, AlephError> {
    let mut graph = store.load_graph_snapshot(partition).await?;
    let paths: HashSet<_> = graph.nodes.iter().map(|node| node.path.as_str()).collect();
    // The old index ignored links to notes removed from the current snapshot.
    graph
        .edges
        .retain(|edge| paths.contains(edge.from.as_str()) && paths.contains(edge.to.as_str()));
    graph
        .validate()
        .map_err(|error| AlephError::other(error.to_string()))?;
    Ok(graph)
}

pub(super) async fn documents(
    partition: &str,
    graph: &GraphSnapshot,
    store: &dyn NoteStore,
) -> Result<Vec<(String, String)>, AlephError> {
    let root = crate::utils::paths::get_note_memory_dir()?;
    let mut remaining = MAX_TOTAL_DOCUMENT_BYTES;
    let mut documents = Vec::new();
    for node in &graph.nodes {
        let Some(entry) = store.get_note_index(&node.path, partition).await? else {
            continue;
        };
        let path = note_content_path(&root, partition, &entry.category, &entry.filename);
        let Ok(file) = tokio::fs::File::open(path).await else {
            continue;
        };
        let limit = remaining.min(MAX_DOCUMENT_BYTES);
        let mut body = Vec::new();
        if file
            .take((limit + 1) as u64)
            .read_to_end(&mut body)
            .await
            .is_err()
        {
            continue;
        }
        if body.len() > limit {
            return Err(AlephError::other("graph documents exceed byte budget"));
        }
        if let Ok(body) = String::from_utf8(body) {
            remaining -= body.len();
            documents.push((node.path.clone(), body));
        }
    }
    Ok(documents)
}
