use super::{Edges, Ids, Outcome};
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

// Independent, iterative DFS for the four probes. Production validates while propagating.
fn validate(edges: &Edges) -> Result<(), String> {
    let mut done = HashMap::with_capacity(edges.len());
    let mut stack = Vec::new();
    for root in edges.keys() {
        stack.push((root, false));
        while let Some((id, exit)) = stack.pop() {
            if exit {
                done.insert(id, true);
                continue;
            }
            match done.get(id) {
                Some(true) => continue,
                Some(false) => return Err("cycle".into()),
                None => {}
            }
            if let Some(deps) = edges.get(id) {
                done.insert(id, false);
                stack.push((id, true));
                stack.extend(deps.iter().map(|dep| (dep, false)));
            }
        }
    }
    Ok(())
}

// Rescan every finding's ancestry from scratch, with no shared reachability cache.
pub fn rescan(edges: &Edges, changed: &Ids) -> Outcome {
    validate(edges)?;
    let mut out = Ids::new();
    let mut seen = HashSet::new();
    let mut stack = Vec::new();
    for (id, deps) in edges {
        seen.clear();
        stack.clear();
        stack.extend(deps);
        while let Some(dep) = stack.pop() {
            if changed.contains(dep) {
                out.insert(id.clone());
                break;
            }
            if seen.insert(dep) {
                if let Some(parents) = edges.get(dep) {
                    stack.extend(parents);
                }
            }
        }
    }
    Ok(out)
}

pub fn rounds(edges: &Edges, changed: &Ids) -> Outcome {
    validate(edges)?;
    let mut frontier: HashSet<_> = changed.iter().collect();
    let mut out = HashSet::new();
    while !frontier.is_empty() {
        let mut next = HashSet::new();
        for (id, deps) in edges {
            if deps.iter().any(|dep| frontier.contains(dep)) && out.insert(id) {
                next.insert(id);
            }
        }
        frontier = next;
    }
    Ok(out.into_iter().cloned().collect())
}

pub struct Index<'a>(HashMap<&'a String, Vec<&'a String>>);

impl<'a> Index<'a> {
    pub fn build(edges: &'a Edges) -> Result<Self, String> {
        validate(edges)?;
        let mut index = Self(HashMap::new());
        for (id, deps) in edges {
            for dep in deps {
                index.0.entry(dep).or_default().push(id);
            }
        }
        Ok(index)
    }

    pub fn entries(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    pub fn lookup(&self, changed: &Ids) -> Ids {
        let mut out = HashSet::new();
        let mut stack: Vec<_> = changed.iter().collect();
        while let Some(dep) = stack.pop() {
            if let Some(children) = self.0.get(dep) {
                for &id in children {
                    if out.insert(id) {
                        stack.push(id);
                    }
                }
            }
        }
        out.into_iter().cloned().collect()
    }
}

pub fn maintained(edges: &Edges, changed: &Ids) -> Outcome {
    Ok(Index::build(edges)?.lookup(changed))
}

pub struct Sql(Connection);

impl Sql {
    pub fn build(edges: &Edges) -> Result<Self, String> {
        validate(edges)?;
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE edge(dep TEXT, child TEXT);
             CREATE INDEX reverse ON edge(dep, child);
             CREATE TABLE changed(id TEXT PRIMARY KEY);",
        )
        .unwrap();
        let tx = db.transaction().unwrap();
        {
            let mut add = tx.prepare("INSERT INTO edge VALUES (?, ?)").unwrap();
            for (id, deps) in edges {
                for dep in deps {
                    add.execute([dep, id]).unwrap();
                }
            }
        }
        tx.commit().unwrap();
        Ok(Self(db))
    }

    pub fn writes(&self) -> u64 {
        self.0.total_changes()
    }

    pub fn lookup(&self, changed: &Ids) -> Ids {
        self.0.execute("DELETE FROM changed", []).unwrap();
        for id in changed {
            self.0
                .execute("INSERT INTO changed VALUES (?)", [id])
                .unwrap();
        }
        let mut query = self
            .0
            .prepare_cached(
                "WITH RECURSIVE stale(id) AS (
                SELECT child FROM edge WHERE dep IN (SELECT id FROM changed)
                UNION
                SELECT child FROM edge JOIN stale ON edge.dep = stale.id
             ) SELECT id FROM stale",
            )
            .unwrap();
        let rows = query.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }
}

pub fn sqlite(edges: &Edges, changed: &Ids) -> Outcome {
    Ok(Sql::build(edges)?.lookup(changed))
}
