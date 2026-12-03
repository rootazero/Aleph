//! [`CanvasStore`] — the whiteboard persistence facade.
//!
//! One canvas is one directory `<root>/<id>/` holding `doc.json` (and, from
//! Task 6 on, `assets/`). Every read-modify-write goes through the
//! [`DocLocks`]/`DocGuard` module boundary in `doc_io` — the store cannot
//! spell an unlocked write. Optimistic concurrency: `apply` carries the
//! caller's `base_revision` and rejects a stale one with the current value,
//! so a lost update is structurally impossible and a conflicted client
//! re-pulls and replays.

use std::path::PathBuf;
use std::sync::Arc;

use aleph_protocol::canvas::{check_title, CanvasDoc, CanvasOp, CanvasRow};
use tracing::warn;

use super::doc_io::DocLocks;
use super::validate;
use crate::gateway::event_bus::GatewayEventBus;

/// Title given to a canvas created without one.
///
/// Data, not a UI label, so it is not localized: it is the string that lands
/// in `doc.json`, in every `canvas.list` row and in the model's view of the
/// library. A client that wants something else says so at creation, or
/// renames afterwards.
const DEFAULT_TITLE: &str = "Untitled";

/// Canvas-layer error, three-way classified (not-found / caller-fixable /
/// internal, plus the revision conflict the protocol is built around).
///
/// Deliberately NO `From<String>`: the moment `?` can auto-convert, the next
/// caller error silently lands as `Internal` — the exact misclassification
/// the three-way split exists to prevent (§4.13c appendix A).
#[derive(Debug, thiserror::Error)]
pub enum CanvasError {
    /// The addressed thing does not exist; the payload names it
    /// ("canvas cv-…" / "asset … in canvas cv-…"). Never conflated with a
    /// parse failure — "failed to parse" and "does not exist" are two
    /// different answers.
    #[error("not found: {0}")]
    NotFound(String),
    /// Caller-fixable input problem (bad id charset, oversized batch, …).
    #[error("invalid canvas request: {0}")]
    Invalid(String),
    /// Stale `base_revision`. Carries the current one so the caller can
    /// re-pull and replay without a second round trip.
    #[error("revision conflict: canvas is at revision {current_revision}")]
    Conflict { current_revision: u64 },
    /// Our side failed: I/O, serialization, or a corrupt document on disk.
    #[error("canvas store error: {0}")]
    Internal(String),
}

/// One library row plus the attribution the wire row deliberately omits.
///
/// `CanvasRow` is the client-facing projection and carries no
/// `owner_user_id` — no renderer wants it, and sending it would be oversend
/// (§5.21: a field must name the line that renders it). The RPC and tool
/// faces still have to FILTER on ownership (`canvas_visible*` needs
/// owner + project), so the listing hands them both halves and they drop
/// the attribution after gating.
pub struct CanvasListing {
    /// Stamped owner; `None` reads as the legacy operator, exactly as
    /// `visibility::owner_or_legacy` resolves it.
    pub owner_user_id: Option<String>,
    /// The wire projection of the same document.
    pub row: CanvasRow,
}

/// File-backed canvas store with per-canvas write locks.
pub struct CanvasStore {
    /// `pub(super)` for the `assets` sibling module, which extends this type
    /// with the asset API and needs the same root and the same locks — a
    /// second lock table would split the critical section in two.
    pub(super) root: PathBuf,
    pub(super) locks: DocLocks,
    pub(super) uploads: std::sync::Mutex<super::assets::PendingAssetUploads>,
    event_bus: Option<Arc<GatewayEventBus>>,
}

impl CanvasStore {
    /// A store rooted at `root` (production: `utils::paths::get_canvas_root()`).
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            locks: DocLocks::new(),
            uploads: std::sync::Mutex::default(),
            event_bus: None,
        }
    }

    /// Attach the gateway event bus so committed applies announce themselves
    /// (`agent_env` precedent — emitting from the store, not the handlers, is
    /// what makes every future in-process mutator announce itself too).
    #[must_use]
    pub fn with_event_bus(mut self, bus: Arc<GatewayEventBus>) -> Self {
        self.event_bus = Some(bus);
        self
    }

    /// Create a new canvas and persist it. Creation goes through the same
    /// per-canvas lock as every other write — the creation path is a
    /// read-modify-write like any other (§5.23b).
    pub async fn create(
        &self,
        title: Option<String>,
        project_id: Option<String>,
        owner_user_id: Option<String>,
    ) -> Result<CanvasDoc, CanvasError> {
        // Second writer of `title`, same gate as `SetDocMeta` — a caller-
        // supplied title is refused rather than silently replaced by the
        // default, because substituting a different value than the one asked
        // for and answering "created" is the quiet lie this gate exists to
        // stop. `None` (no title asked for) still takes the default.
        let title = match title {
            Some(t) => {
                check_title(&t).map_err(|why| CanvasError::Invalid(why.to_string()))?;
                t
            }
            None => DEFAULT_TITLE.to_string(),
        };
        let id = format!("cv-{}", uuid::Uuid::new_v4().simple());
        let now = now_ms();
        let mut guard = self.locks.lock(&id, self.doc_path(&id)).await?;
        // Existence guard: a residual `<root>/<id>/doc.json` (manual restore,
        // operator copy-paste, leftover from a previous install) used to be
        // silently overwritten because `insert()` replaced whatever the read
        // loaded. UUID collisions are unreachable in practice, but the
        // contract now refuses on principle so a future caller passing a
        // hand-built id cannot eat an unrelated canvas.
        if guard.existing_mut().is_some() {
            return Err(CanvasError::Internal(format!(
                "canvas id collision: {id} already exists"
            )));
        }
        guard.insert(CanvasDoc {
            id,
            title,
            owner_user_id,
            project_id,
            revision: 1,
            shapes: Vec::new(),
            decks: Vec::new(),
            created_at_ms: now,
            updated_at_ms: now,
            timeline: None,
        });
        let committed = guard.commit().await?;
        Ok(committed.clone())
    }

    /// Read one document. A parse failure is `Internal`, never `NotFound`.
    pub async fn get(&self, id: &str) -> Result<CanvasDoc, CanvasError> {
        Self::checked_id(id)?;
        match super::doc_io::read(&self.doc_path(id)).await? {
            Some(doc) => {
                // The directory name and the document id are ONE identity. The
                // listing already refuses a mismatch (it skips such a row), so
                // `get` has to reach the same conclusion: otherwise a
                // mismatched document is invisible in the library yet
                // addressable by its directory id, and every asset path
                // derived from it points at a different directory.
                // (2026-11-20 severed-wire audit CAN-02.)
                if doc.id != id {
                    warn!(canvas = %id, doc_id = %doc.id,
                        "canvas: document id does not match its directory");
                    return Err(CanvasError::Internal(format!(
                        "canvas {id} holds a document with id {}",
                        doc.id
                    )));
                }
                Ok(doc)
            }
            None => Err(CanvasError::NotFound(format!("canvas {id}"))),
        }
    }

    /// Enumerate the library. A broken row is skipped LOUDLY (named `warn!`)
    /// — never silently, and never fails the whole listing (§5.23b). Every
    /// RPC/tool face uses the listing form because it needs the
    /// `owner_user_id` for visibility filtering.
    pub async fn list_entries(&self) -> Result<Vec<CanvasListing>, CanvasError> {
        let mut rows = Vec::new();
        let mut entries = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            // A root that does not exist yet is an empty library, not a fault.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(rows),
            Err(e) => {
                // A root that cannot be enumerated is NOT an empty library:
                // reporting "no canvases" here hides every canvas from the
                // Panel and from the model at once, and the caller cannot
                // tell "the library is empty" from "the library is
                // unreadable". (2026-11-20 severed-wire audit CAN-05.)
                return Err(CanvasError::Internal(format!(
                    "cannot enumerate canvas root {}: {e}",
                    self.root.display()
                )));
            }
        };
        loop {
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(e) => {
                    // A half-enumerated library is not a library: the rows
                    // collected so far would be presented as the complete set.
                    // (2026-11-20 severed-wire audit CAN-05.)
                    return Err(CanvasError::Internal(format!(
                        "canvas directory enumeration failed mid-way: {e}"
                    )));
                }
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            // `metadata` (not `entry.file_type()`) FOLLOWS symlinks, so a
            // canvas directory reached through a symlink still counts as a
            // row — `Path::is_dir()` had that same property, and losing it
            // would silently drop a row from the library. A failed stat is
            // "unknown", and unknown is not "a row": skipped LOUDLY, like
            // every other broken row here (§5.23b).
            match tokio::fs::metadata(entry.path()).await {
                Ok(metadata) if metadata.is_dir() => {}
                Ok(_) => continue, // stray files (.DS_Store and friends) are not rows
                Err(e) => {
                    warn!(canvas = %name, error = %e,
                        "canvas: cannot stat canvas entry — skipping");
                    continue;
                }
            }
            match super::doc_io::read(&entry.path().join("doc.json")).await {
                Ok(Some(doc)) => {
                    if doc.id != name {
                        warn!(canvas = %name, doc_id = %doc.id,
                            "canvas: doc.json id does not match its directory — skipping unaddressable document");
                        continue;
                    }
                    rows.push(CanvasListing {
                        owner_user_id: doc.owner_user_id,
                        row: CanvasRow {
                            id: doc.id,
                            title: doc.title,
                            revision: doc.revision,
                            shape_count: doc.shapes.len() as u64,
                            project_id: doc.project_id,
                            updated_at_ms: doc.updated_at_ms,
                        },
                    });
                }
                // A canvas dir with no doc.json (crash between mkdir and
                // rename) and a doc that will not parse both skip LOUDLY —
                // a silent skip is how a document vanishes from every
                // surface at once while its bytes sit intact on disk.
                Ok(None) => {
                    warn!(canvas = %name, "canvas: directory has no doc.json — skipping");
                }
                Err(e) => {
                    warn!(canvas = %name, error = %e, "canvas: unreadable doc.json — skipping");
                }
            }
        }
        // read_dir order is platform noise; the library listing is stable.
        rows.sort_by(|a, b| {
            b.row
                .updated_at_ms
                .cmp(&a.row.updated_at_ms)
                .then_with(|| a.row.id.cmp(&b.row.id))
        });
        Ok(rows)
    }

    /// The only write entry point: validate, lock, check `base_revision`,
    /// apply in place, bump revision, commit, publish — the last two inside
    /// the same critical section. Returns the new revision.
    pub async fn apply(
        &self,
        id: &str,
        base_revision: u64,
        ops: Vec<CanvasOp>,
        actor: Option<String>,
    ) -> Result<u64, CanvasError> {
        Self::checked_id(id)?;
        validate::ops_shape(&ops)?;
        let mut guard = self.locks.lock(id, self.doc_path(id)).await?;
        let doc = guard
            .existing_mut()
            .ok_or_else(|| CanvasError::NotFound(format!("canvas {id}")))?;
        if doc.revision != base_revision {
            return Err(CanvasError::Conflict {
                current_revision: doc.revision,
            });
        }
        // In-place application; on failure the guard drops uncommitted and
        // the half-applied copy never reaches disk.
        validate::apply_ops(doc, &ops)?;
        doc.revision += 1;
        doc.updated_at_ms = now_ms();
        // The byte budget is checked HERE, after the revision and the
        // timestamp have been bumped and before the commit: those two
        // fields are part of the bytes that land on disk, so the gate has
        // to measure the document as it will be written. A rejection drops
        // the guard uncommitted — the file on disk is left exactly as it
        // was.
        validate::check_document_size(doc)?;
        // `commit(&mut self)` keeps the per-canvas lock (see doc_io): the
        // publish below must happen inside the same critical section, or two
        // racing applies could publish in reverse revision order.
        let committed = guard.commit().await?;
        let new_revision = committed.revision;
        // The committed batch is what defines "referenced" from here on —
        // snapshot it while still inside the critical section, so the sweep
        // below can never race a later apply's references.
        let referenced: std::collections::HashSet<String> = committed
            .shapes
            .iter()
            .flat_map(|s| s.asset_ids())
            .map(str::to_string)
            .collect();
        self.emit_updated(committed, &ops, actor.as_deref());
        // Orphan sweep in passing (assets.rs): best-effort — a failed sweep
        // must never fail the apply that already committed and announced.
        if let Err(e) = self.sweep_assets_with(id, &referenced).await {
            warn!(canvas = %id, error = %e,
                "canvas: orphan asset sweep after apply failed");
        }
        Ok(new_revision)
    }

    /// Delete a canvas — document, assets, directory. Owner-only enforcement
    /// lives on the RPC face (Task 8), not here.
    pub async fn delete(&self, id: &str) -> Result<(), CanvasError> {
        Self::checked_id(id)?;
        let mut guard = match self.locks.lock(id, self.doc_path(id)).await {
            Ok(guard) => guard,
            Err(CanvasError::Internal(_)) => {
                // The document could not be read (unparseable, over the read
                // cap, or unreadable). It is still deletable: the lock was
                // released by the failed read, so reacquire it before removing
                // the tree.
                let guard = self.locks.lock_for_delete(id, self.doc_path(id)).await?;
                let dir = self.root.join(id);
                tokio::fs::remove_dir_all(&dir).await.map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        CanvasError::NotFound(format!("canvas {id}"))
                    } else {
                        CanvasError::Internal(format!("failed to delete corrupt canvas {id}: {e}"))
                    }
                })?;
                drop(guard);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if guard.existing_mut().is_none() {
            // No document, but the directory may still be a leftover from a
            // partial `create()` (commit failed after `create_dir_all`
            // succeeded). Sweep the directory anyway so a future
            // `list_entries` walk does not keep `warn!`-ing about an empty
            // canvas dir forever. Idempotent — `NotFound` from `remove_dir`
            // is swallowable because the directory might also be missing.
            let dir = self.root.join(id);
            match tokio::fs::remove_dir_all(&dir).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(CanvasError::Internal(format!(
                        "failed to clean leftover canvas dir {id}: {e}"
                    )));
                }
            }
            return Err(CanvasError::NotFound(format!("canvas {id}")));
        }
        // KEEP the per-canvas lock through `remove_dir_all`. The previous
        // shape dropped the guard first to avoid blocking other ops on the
        // same canvas during a many-asset removal, but `remove_dir_all` is
        // an awaited syscall — dropping the guard before awaiting lets a
        // racing `apply` acquire the lock, read the (still-present) doc,
        // and `commit` (which calls `create_dir_all` + `atomic_write_file`).
        // If the commit lands AFTER `remove_dir_all` finishes, the new
        // doc.json survives — the canvas "resurrects" after delete returned
        // Ok, which is the silent state corruption this gate exists to
        // prevent. With the lock held, racing applies wait, read the
        // removed doc as `None`, and bail with NotFound. `remove_dir_all`
        // failing with NotFound (an operator-`rm`'d dir, or — before this
        // change — a racing concurrent delete) is treated as success: the
        // canvas is gone either way.
        let dir = self.root.join(id);
        match tokio::fs::remove_dir_all(&dir).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(CanvasError::Internal(format!(
                    "failed to delete canvas {id}: {e}"
                )));
            }
        }
        // Guard drops when this scope ends; releasing it explicitly would
        // do nothing different.
        Ok(())
    }

    /// Publish `canvas.updated` for a committed batch. Called INSIDE the
    /// per-canvas critical section (the guard is still alive), so event
    /// order can never diverge from commit order — pinned by
    /// `events_publish_in_revision_order_under_contention`.
    ///
    /// The frame self-reports the document's owner and project link so the
    /// delivery plane can classify it without any index seeding (§4.8 mine
    /// H); the Panel parses the same payload as
    /// `aleph_protocol::canvas::CanvasUpdated` and ignores the extras.
    fn emit_updated(&self, doc: &CanvasDoc, ops: &[CanvasOp], actor: Option<&str>) {
        let Some(bus) = &self.event_bus else { return };
        let frame = crate::gateway::events::GatewayEventFrame::CanvasUpdated {
            canvas_id: doc.id.clone(),
            revision: doc.revision,
            ops: ops.to_vec(),
            actor: actor.map(str::to_string),
            owner_user_id: doc.owner_user_id.clone(),
            project_id: doc.project_id.clone(),
        };
        // A full broadcast channel or a serialization failure must never fail
        // the apply that already committed; the frame is an announcement, and
        // `chat.history`-style re-pull (`canvas.get`) remains the authority.
        if let Err(e) = bus.publish_frame(&frame) {
            warn!(canvas = %doc.id, error = %e, "canvas: failed to publish canvas.updated");
        }
    }

    pub(super) fn doc_path(&self, id: &str) -> PathBuf {
        self.root.join(id).join("doc.json")
    }

    /// Every path join sits behind this gate: the id charset has no
    /// separators and no dots, so `root.join(id)` cannot traverse.
    pub(super) fn checked_id(id: &str) -> Result<(), CanvasError> {
        if validate::is_valid_id(id) {
            Ok(())
        } else {
            Err(CanvasError::Invalid(format!(
                "invalid canvas id {id:?}: expected [A-Za-z0-9_-], 1..=64 chars"
            )))
        }
    }
}

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::canvas::{
        Deck, FracIndex, Shape, ShapeCommon, ShapeStyle, MAX_SHAPES, MAX_TITLE_BYTES,
    };

    fn note(id: &str, text: &str) -> Shape {
        Shape::Note {
            common: ShapeCommon {
                id: id.to_string(),
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 200.0,
                z: FracIndex::first(),
                parent_id: None,
                reveal: None,
            },
            style: ShapeStyle::default(),
            text: text.to_string(),
        }
    }

    fn upsert_note(id: &str) -> CanvasOp {
        CanvasOp::UpsertShape {
            shape: note(id, "hi"),
        }
    }

    fn note_text(shape: &Shape) -> &str {
        match shape {
            Shape::Note { text, .. } => text,
            other => panic!("expected a note, got {other:?}"),
        }
    }

    /// Both writers of `title` pass the same gate. `create` refuses an
    /// inadmissible title rather than quietly substituting the default —
    /// answering "created" with a different title than the one asked for is
    /// the silent lie the gate exists to stop.
    #[tokio::test]
    async fn create_refuses_an_inadmissible_title_instead_of_defaulting() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let err = store
            .create(
                Some("x".repeat(MAX_TITLE_BYTES + 1)),
                None,
                Some("u1".into()),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, CanvasError::Invalid(_)),
            "an over-cap title is caller-fixable, not internal: {err:?}"
        );
        assert!(
            store
                .list_entries()
                .await
                .expect("listing succeeds")
                .is_empty(),
            "a refused create must leave nothing on disk"
        );
        // No title asked for still takes the default.
        let doc = store.create(None, None, Some("u1".into())).await.unwrap();
        assert_eq!(doc.title, DEFAULT_TITLE);
    }

    /// The second writer: `SetDocMeta`. The gate runs pre-lock (`ops_shape`),
    /// so a refused batch never reaches the document — the title, and every
    /// other op that rode along in the same batch, stay exactly as they were.
    #[tokio::test]
    async fn a_set_doc_meta_over_the_title_cap_lands_nothing_from_its_batch() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store
            .create(Some("keep me".into()), None, Some("u1".into()))
            .await
            .unwrap();
        let err = store
            .apply(
                &doc.id,
                doc.revision,
                vec![
                    upsert_note("n1"),
                    CanvasOp::SetDocMeta {
                        title: "x".repeat(MAX_TITLE_BYTES + 1),
                        timeline: None,
                    },
                ],
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CanvasError::Invalid(_)), "{err:?}");

        let after = store.get(&doc.id).await.unwrap();
        assert_eq!(after.title, "keep me", "the title must be untouched");
        assert!(
            after.shapes.is_empty(),
            "the sibling op in the refused batch must not have landed either"
        );
        assert_eq!(
            after.revision, doc.revision,
            "a refused batch burns no revision"
        );
    }

    /// A newline in a title would break the one-line library row it now
    /// navigates by, and it is the shape that forges structure in text the
    /// model reads back.
    #[tokio::test]
    async fn a_control_character_in_a_title_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, Some("u1".into())).await.unwrap();
        let err = store
            .apply(
                &doc.id,
                doc.revision,
                vec![CanvasOp::SetDocMeta {
                    title: "line\nbreak".to_string(),
                    timeline: None,
                }],
                None,
            )
            .await
            .unwrap_err();
        assert!(matches!(err, CanvasError::Invalid(_)), "{err:?}");
    }

    /// One rejection per drawing-infrastructure gate, each driven through
    /// the real `apply` so the refusal is proven to reach the store's edge,
    /// and each asserting the document is untouched afterwards (a refused
    /// batch lands nothing — the title-cap discipline, re-used).
    ///
    /// The non-finite `bend` arm has no wire case: JSON cannot spell NaN or
    /// infinity, so `serde_json` refuses such a document before the gate
    /// ever sees it. It is exercised through the Rust value path, which is
    /// the path the tool face and in-process callers take.
    #[tokio::test]
    async fn every_drawing_gate_refuses_and_lands_nothing() {
        use aleph_protocol::canvas::{
            ArrowEnd, ArrowHead, Ease, Reveal, RevealMode, Timeline, MAX_PATH_D_BYTES,
            MAX_REVEAL_MS,
        };
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, Some("u1".into())).await.unwrap();

        let common = || ShapeCommon {
            id: "s1".to_string(),
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
            z: FracIndex::first(),
            parent_id: None,
            reveal: None,
        };
        let path = |d: &str| Shape::Path {
            common: common(),
            style: ShapeStyle::default(),
            d: d.to_string(),
            closed: false,
        };
        let bad_color = Shape::Note {
            common: common(),
            style: ShapeStyle {
                color: "#abc".to_string(),
                ..ShapeStyle::default()
            },
            text: String::new(),
        };
        let bad_bend = Shape::Arrow {
            common: common(),
            start: ArrowEnd {
                x: 0.0,
                y: 0.0,
                bind: None,
            },
            end: ArrowEnd {
                x: 1.0,
                y: 1.0,
                bind: None,
            },
            style: ShapeStyle::default(),
            label: String::new(),
            bend: f64::NAN,
            head_start: ArrowHead::None,
            head_end: ArrowHead::Arrow,
        };
        let with_reveal = |reveal: Reveal| Shape::Note {
            common: ShapeCommon {
                reveal: Some(reveal),
                ..common()
            },
            style: ShapeStyle::default(),
            text: String::new(),
        };
        let oversize_d = format!("M0 0 {}", "L1 1 ".repeat(MAX_PATH_D_BYTES / 5));
        assert!(oversize_d.len() > MAX_PATH_D_BYTES);

        let cases: Vec<(&str, CanvasOp)> = vec![
            ("bad color", CanvasOp::UpsertShape { shape: bad_color }),
            (
                "bad path d",
                CanvasOp::UpsertShape {
                    shape: path("M0 0 A1 1 0 0 1 2 2"),
                },
            ),
            (
                "oversize path d",
                CanvasOp::UpsertShape {
                    shape: path(&oversize_d),
                },
            ),
            ("non-finite bend", CanvasOp::UpsertShape { shape: bad_bend }),
            (
                "reveal duration 0",
                CanvasOp::UpsertShape {
                    shape: with_reveal(Reveal {
                        start_ms: 0,
                        duration_ms: 0,
                        ease: Ease::default(),
                        mode: RevealMode::default(),
                    }),
                },
            ),
            (
                "reveal overflow",
                CanvasOp::UpsertShape {
                    shape: with_reveal(Reveal {
                        start_ms: MAX_REVEAL_MS,
                        duration_ms: 1,
                        ease: Ease::default(),
                        mode: RevealMode::default(),
                    }),
                },
            ),
            (
                "timeline overflow",
                CanvasOp::SetDocMeta {
                    title: "t".to_string(),
                    timeline: Some(Timeline {
                        total_ms: Some(MAX_REVEAL_MS + 1),
                        hold_ms: 0,
                    }),
                },
            ),
        ];
        for (why, op) in cases {
            let err = store
                .apply(
                    &doc.id,
                    doc.revision,
                    vec![upsert_note("n-sibling"), op],
                    None,
                )
                .await
                .unwrap_err();
            assert!(matches!(err, CanvasError::Invalid(_)), "{why}: {err:?}");
            let after = store.get(&doc.id).await.unwrap();
            assert_eq!(after.revision, doc.revision, "{why}: burned a revision");
            assert!(after.shapes.is_empty(), "{why}: the sibling op landed");
            assert!(after.timeline.is_none(), "{why}");
        }

        // The positive half: the same gates admit a well-formed batch, and
        // the timeline lands (and an empty one clears it).
        let r = store
            .apply(
                &doc.id,
                doc.revision,
                vec![
                    CanvasOp::UpsertShape {
                        shape: path("M0 0 L10 0 L10 10 Z"),
                    },
                    CanvasOp::SetDocMeta {
                        title: "t".to_string(),
                        timeline: Some(Timeline {
                            total_ms: Some(5_000),
                            hold_ms: 500,
                        }),
                    },
                ],
                None,
            )
            .await
            .unwrap();
        let after = store.get(&doc.id).await.unwrap();
        assert_eq!(after.shapes.len(), 1);
        assert_eq!(
            after.timeline,
            Some(Timeline {
                total_ms: Some(5_000),
                hold_ms: 500
            })
        );
        store
            .apply(
                &doc.id,
                r,
                vec![CanvasOp::SetDocMeta {
                    title: "t".to_string(),
                    timeline: Some(Timeline::default()),
                }],
                None,
            )
            .await
            .unwrap();
        assert!(
            store.get(&doc.id).await.unwrap().timeline.is_none(),
            "the empty timeline is never stored"
        );
        drop(dir);
    }

    /// The gate is on **writes**. A document already on disk whose title
    /// predates the cap keeps listing and opening — a read-side gate would
    /// make existing canvases disappear from every surface at once, which is
    /// precisely the failure `list`'s loud-skip discipline is built to avoid.
    #[tokio::test]
    async fn a_stored_title_that_predates_the_cap_still_lists_and_opens() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, Some("u1".into())).await.unwrap();

        // Write a pre-gate title straight to disk, the way an older build did.
        let path = dir.path().join(&doc.id).join("doc.json");
        let mut raw: CanvasDoc =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        raw.title = "y".repeat(MAX_TITLE_BYTES * 3);
        tokio::fs::write(&path, serde_json::to_vec(&raw).unwrap())
            .await
            .unwrap();

        assert_eq!(
            store.list_entries().await.expect("listing succeeds").len(),
            1,
            "it must still list"
        );
        assert_eq!(
            store.get(&doc.id).await.unwrap().title.len(),
            MAX_TITLE_BYTES * 3,
            "and still open, verbatim"
        );
    }

    #[tokio::test]
    async fn apply_with_stale_revision_returns_conflict_with_current() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store
            .create(Some("t".into()), None, Some("u1".into()))
            .await
            .unwrap();
        let op = upsert_note("n1");
        let r1 = store
            .apply(&doc.id, doc.revision, vec![op.clone()], None)
            .await
            .unwrap();
        let err = store
            .apply(&doc.id, doc.revision, vec![op], None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CanvasError::Conflict { current_revision } if current_revision == r1),
            "stale base must carry the current revision: {err:?}"
        );
        // Guard lives past every assertion.
        drop(dir);
    }

    #[tokio::test]
    async fn concurrent_applies_serialize_one_wins_one_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(CanvasStore::new(dir.path().to_path_buf()));
        let doc = store.create(None, None, None).await.unwrap();
        let base = doc.revision;

        let spawn_apply = |shape_id: &'static str| {
            let store = Arc::clone(&store);
            let id = doc.id.clone();
            tokio::spawn(async move {
                store
                    .apply(&id, base, vec![upsert_note(shape_id)], None)
                    .await
            })
        };
        let ra = spawn_apply("a");
        let rb = spawn_apply("b");
        let (ra, rb) = (ra.await.unwrap(), rb.await.unwrap());

        let (winner, loser) = match (ra, rb) {
            (Ok(r), Err(e)) | (Err(e), Ok(r)) => (r, e),
            other => panic!("expected exactly one Ok and one Conflict, got {other:?}"),
        };
        assert!(
            matches!(loser, CanvasError::Conflict { current_revision } if current_revision == winner),
            "the loser must be told the winner's revision"
        );
        let on_disk = store.get(&doc.id).await.unwrap();
        assert_eq!(on_disk.revision, winner, "disk must carry the winner");
        assert_eq!(on_disk.shapes.len(), 1, "exactly one batch landed");
        drop(dir);
    }

    #[tokio::test]
    async fn delete_shape_op_removes_it_and_upsert_replaces_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, None).await.unwrap();

        let r1 = store
            .apply(
                &doc.id,
                doc.revision,
                vec![
                    CanvasOp::UpsertShape {
                        shape: note("n1", "one"),
                    },
                    upsert_note("n2"),
                ],
                None,
            )
            .await
            .unwrap();

        // Upsert of an existing id replaces in place — same slot, no growth.
        let r2 = store
            .apply(
                &doc.id,
                r1,
                vec![CanvasOp::UpsertShape {
                    shape: note("n1", "two"),
                }],
                None,
            )
            .await
            .unwrap();
        let d = store.get(&doc.id).await.unwrap();
        assert_eq!(d.shapes.len(), 2);
        assert_eq!(d.shapes[0].id(), "n1", "replace-in-place keeps position");
        assert_eq!(note_text(&d.shapes[0]), "two");

        // Delete removes it; deleting a missing id is a no-op, not an error.
        let r3 = store
            .apply(
                &doc.id,
                r2,
                vec![
                    CanvasOp::DeleteShape { id: "n1".into() },
                    CanvasOp::DeleteShape {
                        id: "never-existed".into(),
                    },
                ],
                None,
            )
            .await
            .unwrap();
        let d = store.get(&doc.id).await.unwrap();
        assert_eq!(d.revision, r3);
        assert_eq!(d.shapes.len(), 1);
        assert_eq!(d.shapes[0].id(), "n2");
        drop(dir);
    }

    #[tokio::test]
    async fn doc_meta_and_deck_ops_apply_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(Some("old".into()), None, None).await.unwrap();

        let deck = Deck {
            id: "d1".into(),
            title: "deck".into(),
            frame_ids: vec!["f1".into()],
        };
        let r1 = store
            .apply(
                &doc.id,
                doc.revision,
                vec![
                    CanvasOp::SetDocMeta {
                        title: "new".into(),
                        timeline: None,
                    },
                    CanvasOp::UpsertDeck { deck: deck.clone() },
                ],
                None,
            )
            .await
            .unwrap();
        let d = store.get(&doc.id).await.unwrap();
        assert_eq!(d.title, "new");
        assert_eq!(d.decks, vec![deck]);

        let _r2 = store
            .apply(
                &doc.id,
                r1,
                vec![CanvasOp::DeleteDeck { id: "d1".into() }],
                None,
            )
            .await
            .unwrap();
        assert!(store.get(&doc.id).await.unwrap().decks.is_empty());
        drop(dir);
    }

    #[tokio::test]
    async fn a_corrupt_doc_json_is_skipped_loudly_by_list_but_errors_on_get() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let good = store.create(Some("ok".into()), None, None).await.unwrap();

        // Hand-write a broken document next to the good one.
        let bad_dir = dir.path().join("cv-corrupt");
        std::fs::create_dir_all(&bad_dir).unwrap();
        std::fs::write(bad_dir.join("doc.json"), "{ this is not json").unwrap();

        let entries = store.list_entries().await.expect("listing succeeds");
        assert_eq!(entries.len(), 1, "the broken row is skipped, not fatal");
        assert_eq!(entries[0].row.id, good.id);

        // "failed to parse" and "does not exist" are two different answers.
        let err = store.get("cv-corrupt").await.unwrap_err();
        assert!(
            matches!(err, CanvasError::Internal(_)),
            "a parse failure must never read as absence: {err:?}"
        );
        drop(dir);
    }

    #[tokio::test]
    async fn shape_count_over_cap_is_rejected_as_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, None).await.unwrap();

        // Seed a document sitting exactly at the cap. Written directly (the
        // test owns the format) — driving 5000 shapes through 500-op batches
        // would test nothing extra and cost seconds.
        let full = CanvasDoc {
            shapes: (0..MAX_SHAPES)
                .map(|i| note(&format!("s{i}"), "x"))
                .collect(),
            ..doc.clone()
        };
        std::fs::write(
            dir.path().join(&doc.id).join("doc.json"),
            serde_json::to_string(&full).unwrap(),
        )
        .unwrap();

        // One shape past the cap: the WHOLE batch is rejected...
        let err = store
            .apply(&doc.id, doc.revision, vec![upsert_note("one_more")], None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, CanvasError::Invalid(_)),
            "over-cap must be caller-fixable Invalid: {err:?}"
        );

        // ...and rejected means NOTHING landed: the same base revision still
        // applies, and a replace-in-place at the cap (no growth) passes.
        let r = store
            .apply(&doc.id, doc.revision, vec![upsert_note("s0")], None)
            .await
            .unwrap();
        assert_eq!(r, doc.revision + 1);
        assert_eq!(store.get(&doc.id).await.unwrap().shapes.len(), MAX_SHAPES);
        drop(dir);
    }

    /// The post-state cap check is taken from a simulated id set, not a
    /// fold that re-checks the ORIGINAL doc for every op. A doc sitting
    /// at `MAX_SHAPES - 1` plus a batch `[UpsertShape s_new, UpsertShape
    /// s_new]` lands as `MAX_SHAPES` — both ops target the same new id, so
    /// the post-state set has exactly one new entry. The old shape counted
    /// the duplicate as two additions and rejected the batch.
    #[tokio::test]
    async fn duplicate_upserts_in_one_batch_count_as_one_shape() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, None).await.unwrap();

        // Seed the doc at exactly MAX_SHAPES - 1.
        let almost_full = CanvasDoc {
            shapes: (0..MAX_SHAPES - 1)
                .map(|i| note(&format!("s{i}"), "x"))
                .collect(),
            ..doc.clone()
        };
        std::fs::write(
            dir.path().join(&doc.id).join("doc.json"),
            serde_json::to_string(&almost_full).unwrap(),
        )
        .unwrap();

        let r = store
            .apply(
                &doc.id,
                doc.revision,
                vec![upsert_note("s_new"), upsert_note("s_new")],
                None,
            )
            .await
            .unwrap();
        assert_eq!(r, doc.revision + 1);
        let after = store.get(&doc.id).await.unwrap();
        assert_eq!(
            after.shapes.len(),
            MAX_SHAPES,
            "duplicate upsert counts as one shape, not two"
        );
        assert!(
            after.shapes.iter().any(|s| s.id() == "s_new"),
            "the new id landed exactly once"
        );
        drop(dir);
    }

    #[tokio::test]
    async fn create_persists_owner_and_project_scope() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store
            .create(Some("t".into()), Some("p-1".into()), Some("u1".into()))
            .await
            .unwrap();
        assert!(doc.id.starts_with("cv-"), "id family: {}", doc.id);
        assert_eq!(doc.revision, 1);

        // A fresh store over the same root — what a restart reads back.
        let reopened = CanvasStore::new(dir.path().to_path_buf());
        let back = reopened.get(&doc.id).await.unwrap();
        assert_eq!(back.owner_user_id.as_deref(), Some("u1"));
        assert_eq!(back.project_id.as_deref(), Some("p-1"));
        assert_eq!(back, doc, "the whole document round-trips");
        drop(dir);
    }

    /// The event-order pin `emit_updated`'s doc points at: 20 contended
    /// applies, a typed subscription, and the received `canvas.updated`
    /// revision sequence must be exactly the commit sequence — strictly
    /// increasing, no gaps, no reordering. This holds ONLY because the
    /// publish happens inside the per-canvas critical section
    /// (`DocGuard::commit(&mut self)` keeps the lock); a publish after the
    /// guard dropped would let two racing applies announce in reverse order.
    /// The apply-result half (each contended apply lands exactly one
    /// distinct revision) is asserted too.
    #[tokio::test]
    async fn events_publish_in_revision_order_under_contention() {
        let dir = tempfile::tempdir().unwrap();
        let bus = Arc::new(GatewayEventBus::new());
        let store =
            Arc::new(CanvasStore::new(dir.path().to_path_buf()).with_event_bus(Arc::clone(&bus)));
        let doc = store
            .create(None, Some("p-1".into()), Some("u1".into()))
            .await
            .unwrap();
        // Subscribe before any writer spawns: a broadcast receiver only sees
        // frames sent after it exists.
        let mut rx = bus.subscribe_typed();

        let mut handles = Vec::new();
        for i in 0..20u32 {
            let store = Arc::clone(&store);
            let id = doc.id.clone();
            handles.push(tokio::spawn(async move {
                loop {
                    let current = store.get(&id).await.unwrap();
                    match store
                        .apply(
                            &id,
                            current.revision,
                            vec![upsert_note(&format!("n{i}"))],
                            None,
                        )
                        .await
                    {
                        Ok(r) => return r,
                        Err(CanvasError::Conflict { .. }) => tokio::task::yield_now().await,
                        Err(e) => panic!("unexpected error under contention: {e:?}"),
                    }
                }
            }));
        }
        let mut revs = Vec::new();
        for h in handles {
            revs.push(h.await.unwrap());
        }
        revs.sort_unstable();
        let expected: Vec<u64> = (doc.revision + 1..=doc.revision + 20).collect();
        assert_eq!(
            revs, expected,
            "each contended apply must land exactly one distinct revision"
        );

        let final_doc = store.get(&doc.id).await.unwrap();
        assert_eq!(final_doc.revision, doc.revision + 20);
        assert_eq!(final_doc.shapes.len(), 20);

        // The event half: what subscribers saw must BE the commit sequence,
        // in order — not merely the same set.
        let mut event_revs = Vec::new();
        while event_revs.len() < 20 {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
                .await
                .expect("all 20 frames must arrive")
                .expect("bus stays open");
            let crate::gateway::events::GatewayEventFrame::CanvasUpdated {
                canvas_id,
                revision,
                owner_user_id,
                project_id,
                ..
            } = frame
            else {
                continue; // nothing else publishes on this private bus
            };
            assert_eq!(canvas_id, doc.id);
            assert_eq!(
                owner_user_id.as_deref(),
                Some("u1"),
                "the frame must self-report its owner for the delivery plane"
            );
            assert_eq!(project_id.as_deref(), Some("p-1"));
            event_revs.push(revision);
        }
        assert_eq!(
            event_revs, expected,
            "publish order must be commit order — the publish runs inside the \
             per-canvas critical section"
        );
        drop(dir);
    }

    #[tokio::test]
    async fn a_path_traversal_id_is_rejected_before_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let long = "x".repeat(65);
        for bad in ["../escape", "a/b", "a\\b", "cv-1.json", "", long.as_str()] {
            let err = store.get(bad).await.unwrap_err();
            assert!(
                matches!(err, CanvasError::Invalid(_)),
                "id {bad:?} must be rejected as Invalid"
            );
        }
        assert!(matches!(
            store.delete("../escape").await.unwrap_err(),
            CanvasError::Invalid(_)
        ));
        assert!(matches!(
            store
                .apply("../escape", 1, vec![upsert_note("n")], None)
                .await
                .unwrap_err(),
            CanvasError::Invalid(_)
        ));
        drop(dir);
    }

    #[tokio::test]
    async fn a_missing_canvas_reads_not_found_on_get_apply_and_delete() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        assert!(matches!(
            store.get("cv-nope").await.unwrap_err(),
            CanvasError::NotFound(_)
        ));
        assert!(matches!(
            store
                .apply("cv-nope", 1, vec![upsert_note("n")], None)
                .await
                .unwrap_err(),
            CanvasError::NotFound(_)
        ));
        assert!(matches!(
            store.delete("cv-nope").await.unwrap_err(),
            CanvasError::NotFound(_)
        ));
        drop(dir);
    }

    #[tokio::test]
    async fn an_invalid_op_batch_is_rejected_without_touching_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(None, None, None).await.unwrap();

        // Empty batch: a client bug, not a no-op revision bump.
        assert!(matches!(
            store
                .apply(&doc.id, doc.revision, vec![], None)
                .await
                .unwrap_err(),
            CanvasError::Invalid(_)
        ));
        // Bad shape id inside an op.
        assert!(matches!(
            store
                .apply(&doc.id, doc.revision, vec![upsert_note("bad/../id")], None)
                .await
                .unwrap_err(),
            CanvasError::Invalid(_)
        ));
        // Nothing landed: same revision, no shapes.
        let unchanged = store.get(&doc.id).await.unwrap();
        assert_eq!(unchanged.revision, doc.revision);
        assert!(unchanged.shapes.is_empty());
        drop(dir);
    }

    #[tokio::test]
    async fn delete_removes_the_directory_and_every_surface_agrees() {
        let dir = tempfile::tempdir().unwrap();
        let store = CanvasStore::new(dir.path().to_path_buf());
        let doc = store.create(Some("gone".into()), None, None).await.unwrap();
        store.delete(&doc.id).await.unwrap();

        assert!(!dir.path().join(&doc.id).exists(), "directory removed");
        assert!(matches!(
            store.get(&doc.id).await.unwrap_err(),
            CanvasError::NotFound(_)
        ));
        assert!(store
            .list_entries()
            .await
            .expect("listing succeeds")
            .is_empty());
        drop(dir);
    }

    /// The lock is held THROUGH `remove_dir_all` — a racing `apply` must
    /// either lose the lock race to `delete` (and read a gone doc, returning
    /// NotFound) or be serialized AFTER the delete and only land its commit
    /// inside a directory that is then reaped. Either way, no doc.json may
    /// survive a delete that returned Ok.
    #[tokio::test]
    async fn a_concurrent_apply_during_delete_never_resurrects_the_canvas() {
        use std::sync::Arc;
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(CanvasStore::new(dir.path().to_path_buf()));
        let doc = store.create(None, None, None).await.unwrap();
        let base = doc.revision;

        let store_c = Arc::clone(&store);
        let id = doc.id.clone();
        let deleter = tokio::spawn(async move { store_c.delete(&id).await });
        let store_a = Arc::clone(&store);
        let id_a = doc.id.clone();
        let applier = tokio::spawn(async move {
            store_a
                .apply(&id_a, base, vec![upsert_note("n_after_delete")], None)
                .await
        });
        let _ = deleter.await.unwrap();
        let apply_result = applier.await.unwrap();

        // Whatever order they ran in, the disk must show "no canvas".
        assert!(
            !dir.path().join(&doc.id).exists(),
            "doc.json must not survive delete even when apply races it: {apply_result:?}"
        );
        // `get` agrees with the disk.
        assert!(matches!(
            store.get(&doc.id).await.unwrap_err(),
            CanvasError::NotFound(_)
        ));
        drop(dir);
    }
}
