use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Return findings that depend directly or transitively on a changed ID.
/// The caller checks study membership and merges this set into existing stale flags.
pub fn affected(
    edges: &BTreeMap<String, Vec<String>>,
    changed: &BTreeSet<String>,
) -> Result<BTreeSet<String>, String> {
    let index: HashMap<_, _> = edges.keys().map(String::as_str).zip(0..).collect();
    let mut children = vec![Vec::new(); edges.len()];
    let mut pending = vec![0usize; edges.len()];
    let mut stale = vec![false; edges.len()];
    let mut ready = Vec::with_capacity(edges.len());
    for (i, deps) in edges.values().enumerate() {
        for dep in deps {
            stale[i] |= changed.contains(dep);
            if let Some(&parent) = index.get(dep.as_str()) {
                children[parent].push(i);
                pending[i] += 1;
            }
        }
        if pending[i] == 0 {
            ready.push(i);
        }
    }

    // Visit the entire graph so even cycles outside the changed subgraph fail.
    let mut visited = 0;
    while let Some(i) = ready.pop() {
        visited += 1;
        for &child in &children[i] {
            stale[child] |= stale[i];
            pending[child] -= 1;
            if pending[child] == 0 {
                ready.push(child);
            }
        }
    }
    if visited != edges.len() {
        return Err("research evidence dependency cycle".into());
    }
    Ok(edges
        .keys()
        .zip(stale)
        .filter(|(_, stale)| *stale)
        .map(|(id, _)| id.clone())
        .collect())
}

#[cfg(test)]
#[path = "evidence/tests.rs"]
mod tests;
