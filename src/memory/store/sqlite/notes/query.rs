use rusqlite::{params, params_from_iter, ToSql};

use crate::error::AlephError;
use crate::memory::notes::store::{NoteFacet, NoteIndexEntry, NotePage, NoteStore};

use super::super::SqliteMemoryBackend;
use super::helpers::row_to_entry;

impl NoteFacet {
    pub(super) fn index_predicate(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Facts => " AND n.category NOT IN ('feedback', 'goal-lessons')",
            Self::Feedback => " AND n.category = 'feedback'",
            Self::Lessons => " AND n.category = 'goal-lessons'",
        }
    }
}

impl SqliteMemoryBackend {
    pub(crate) async fn search_notes_fts_multi_with_facet(
        &self,
        query: &str,
        partitions: &[String],
        limit: usize,
        facet: NoteFacet,
    ) -> Result<Vec<NoteIndexEntry>, AlephError> {
        if matches!(facet, NoteFacet::All) {
            return self.search_notes_fts_multi(query, partitions, limit).await;
        }
        let mut entries = Vec::new();
        for partition in partitions {
            entries.extend(
                self.search_notes_in_partition(query, partition, limit, facet)
                    .await?,
            );
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.updated_at));
        entries.truncate(limit);
        Ok(entries)
    }

    pub(super) async fn search_notes_in_partition(
        &self,
        query: &str,
        agent_id: &str,
        limit: usize,
        facet: NoteFacet,
    ) -> Result<Vec<NoteIndexEntry>, AlephError> {
        // An empty / whitespace-only query would build a bare `MATCH '""'`,
        // which FTS5 can reject as a syntax error. Nothing can match it, so
        // short-circuit to "no results" before touching the connection.
        if query.split_whitespace().next().is_none() {
            return Ok(Vec::new());
        }

        let query = query.to_string();
        let agent_id = agent_id.to_string();
        self.with_conn(move |conn| {
            // FTS5 reserves `[`, `]`, `^`, `*`, `:`, `(`, `)`, `"` and operator
            // keywords (`AND`, `OR`, `NOT`, `NEAR`). Raw user/transcript queries
            // routinely contain brackets (`[user]`, code snippets, JSON), which
            // makes the unquoted MATCH binding raise `fts5: syntax error near "["`.
            // Each whitespace-separated term becomes its own FTS5 phrase (embedded
            // quotes doubled per FTS5 escaping) joined with OR — binding the WHOLE
            // query as one phrase required the exact token sequence, so multi-word
            // natural-language queries matched nothing. `ORDER BY rank` (bm25)
            // then puts notes matching more/rarer terms first.
            let phrase = |t: &str| format!("\"{}\"", t.replace('"', "\"\""));
            let terms: Vec<String> = query.split_whitespace().map(phrase).collect();
            let match_expr = if terms.len() <= 1 {
                phrase(query.trim())
            } else {
                terms.join(" OR ")
            };

            // Run one FTS table (unicode61 primary or trigram companion). `table`
            // is a compile-time constant, so interpolating it is injection-safe.
            let facet = facet.index_predicate();
            let run_fts = |table: &str, expr: &str| -> Result<Vec<NoteIndexEntry>, AlephError> {
                let sql = format!(
                    "SELECT n.*, \
                     (SELECT COUNT(*) FROM notes_links WHERE from_note = n.path AND agent_id = n.agent_id) AS link_count \
                     FROM {table} f \
                     JOIN notes_index n ON n.path = f.path AND n.agent_id = f.agent_id \
                     WHERE {table} MATCH ?1 AND f.agent_id = ?2{facet} \
                     ORDER BY rank \
                     LIMIT ?3"
                );
                let mut stmt = conn
                    .prepare(&sql)
                    .map_err(|e| AlephError::config(format!("search_notes_fts prepare: {e}")))?;
                let rows = stmt
                    .query_map(params![expr, agent_id, i64::try_from(limit).unwrap_or(i64::MAX)], row_to_entry)
                    .map_err(|e| AlephError::config(format!("search_notes_fts query: {e}")))?;
                let mut out = Vec::new();
                for row in rows {
                    out.push(
                        row.map_err(|e| AlephError::config(format!("search_notes_fts row: {e}")))?,
                    );
                }
                Ok(out)
            };

            let mut entries = run_fts("notes_fts", &match_expr)?;

            // CJK substring recall: `unicode61` indexes a run of CJK ideographs as a
            // single token, so the CJK word `记忆` never matches inside `记忆管理`. For CJK-bearing
            // queries also consult the trigram companion. Build the MATCH from
            // per-term OR (mirroring the unicode61 leg), keeping only terms of ≥3
            // chars — the trigram tokenizer's minimum — so a multi-word CJK query
            // (e.g. `记忆管理 系统运维`) still substring-matches each word; a single
            // whole-phrase MATCH would fail across the interior spaces. New hits are
            // merged in, capped at `limit`. ASCII-only queries skip this entirely and
            // keep byte-identical behaviour.
            if query
                .chars()
                .any(crate::memory::notes::links::mentions::is_cjk)
            {
                let tri_terms: Vec<String> = query
                    .split_whitespace()
                    .filter(|t| t.chars().count() >= 3)
                    .map(phrase)
                    .collect();
                if !tri_terms.is_empty() {
                    let tri_expr = tri_terms.join(" OR ");
                    let seen: std::collections::HashSet<String> =
                        // rust-doctor-disable-next-line excessive-clone
                        entries.iter().map(|e| e.path.clone()).collect();
                    for entry in run_fts("notes_fts_trigram", &tri_expr)? {
                        if entries.len() >= limit {
                            break;
                        }
                        if !seen.contains(entry.path.as_str()) {
                            entries.push(entry);
                        }
                    }
                }
            }
            Ok(entries)
        })
        .await
    }

    pub(crate) async fn list_note_page(
        &self,
        partitions: &[String],
        facet: NoteFacet,
        limit: usize,
        offset: usize,
    ) -> Result<NotePage, AlephError> {
        if partitions.is_empty() {
            return Ok(NotePage {
                entries: Vec::new(),
                total: 0,
            });
        }
        let mut partitions = partitions.to_vec();
        partitions.sort_unstable();
        partitions.dedup();
        self.with_conn(move |conn| {
            let read_page = || -> rusqlite::Result<NotePage> {
                let tx = conn.unchecked_transaction()?;
                let facet = facet.index_predicate();
                let placeholders = vec!["?"; partitions.len()].join(", ");
                let total = tx.query_row(
                    &format!("SELECT COUNT(*) FROM notes_index n WHERE n.agent_id IN ({placeholders}){facet}"),
                    params_from_iter(&partitions),
                    |row| row.get(0),
                )?;
                let mut entries = Vec::new();
                let offset = i64::try_from(offset).unwrap_or(i64::MAX);
                if limit > 0 && offset < total {
                    // SQLite merges the ordered index scans. Load note metadata and
                    // count links only for the bounded set of selected keys.
                    let scan = format!(
                        "SELECT n.agent_id, n.path, n.updated_at FROM notes_index n WHERE n.agent_id = ?{facet}"
                    );
                    let scans = vec![scan.as_str(); partitions.len()].join(" UNION ALL ");
                    let mut stmt = tx.prepare(&format!(
                        "WITH page AS (\n\
                            {scans} ORDER BY updated_at DESC, agent_id, path LIMIT ? OFFSET ?\n\
                         ) SELECT n.*, (SELECT COUNT(*) FROM notes_links l\n\
                             WHERE l.from_note = n.path AND l.agent_id = n.agent_id) AS link_count\n\
                         FROM page JOIN notes_index n USING (agent_id, path)\n\
                         ORDER BY page.updated_at DESC, page.agent_id, page.path"
                    ))?;
                    let limit = i64::try_from(limit).unwrap_or(i64::MAX);
                    let mut bindings: Vec<&dyn ToSql> = partitions.iter().map(|id| id as &dyn ToSql).collect();
                    bindings.extend([&limit as &dyn ToSql, &offset]);
                    entries = stmt
                        .query_map(params_from_iter(bindings), row_to_entry)?
                        .collect::<rusqlite::Result<_>>()?;
                }
                tx.commit()?;
                Ok(NotePage { entries, total })
            };
            read_page().map_err(|error| AlephError::config(format!("list_note_page: {error}")))
        })
        .await
    }
}
