//! Optimistic ops pipeline for the whiteboard editor — all of it pure and
//! unit-tested on the native target. Both Panel renderers share these document edits and send queues.
//!
//! # The pipeline
//!
//! Every local edit becomes a `Vec<CanvasOp>` that is (1) applied to the doc
//! signal immediately ([`apply_local`]), (2) recorded on the [`UndoStack`],
//! and (3) handed to the [`SendQueue`], which keeps **one batch in flight at
//! a time** — ops produced while a batch is on the wire are queued and go out
//! as the next batch after the ack. `base_revision` is *not* stored here: the
//! doc signal's `revision` field is server truth (set by fetch and by ack,
//! never bumped optimistically), and the sender reads it at send time — a
//! second copy in this queue would be the second source the §0 criteria warn
//! about.
//!
//! # `apply_local` mirrors the server, verbatim
//!
//! The server's `validate::apply_ops` is the semantic single source for what
//! an op does. This module cannot call it (the Panel does not depend on
//! `alephcore`), so it carries a token-identical copy of the mutation loop,
//! and `apply_local_matches_the_server_apply_ops_loop_verbatim` below pins
//! the two against each other at the source level: change either side and the
//! test names the drift. The server's post-state `MAX_SHAPES` check is
//! deliberately outside the pin — the server enforces caps; the Panel only
//! replays ops the server has already accepted (or is about to judge).
//!
//! # Conflict recovery (the protocol's whole point)
//!
//! A stale `base_revision` comes back as the `REVISION_CONFLICT` JSON-RPC
//! code, classified at the API boundary into
//! `api::canvas::CanvasApplyError::Conflict` (both sides read the one
//! constant in `aleph_protocol::jsonrpc` — this crate held a message-phrase
//! detector until 2026-08-17, when `rpc_call_with_code` started carrying the
//! code). On conflict the editor: refetches the doc, replays
//! [`SendQueue::recover`]'s pending ops (refused batch first, queued ops
//! after — original order) on the fresh doc, and resends them as one batch
//! against the fresh revision.

use aleph_protocol::canvas::{CanvasDoc, CanvasOp};

/// Undo history depth. Oldest entries fall off first.
const UNDO_CAP: usize = 200;

/// Apply an ops batch to a document, with the server's exact semantics.
///
/// The `for` loop below is a token-for-token copy of the one inside
/// `src/canvas/validate.rs::apply_ops` — kept identical on purpose, and
/// pinned by the source-comparison test at the bottom of this file. Do not
/// "improve" one side without the other.
pub fn apply_local(doc: &mut CanvasDoc, ops: &[CanvasOp]) {
    for op in ops {
        match op {
            CanvasOp::UpsertShape { shape } => {
                match doc.shapes.iter_mut().find(|s| s.id() == shape.id()) {
                    Some(slot) => *slot = shape.clone(),
                    None => doc.shapes.push(shape.clone()),
                }
            }
            CanvasOp::DeleteShape { id } => doc.shapes.retain(|s| s.id() != id),
            CanvasOp::SetDocMeta { title, timeline } => {
                doc.title.clone_from(title);
                if let Some(t) = timeline {
                    doc.timeline = Some(*t).filter(|t| !t.is_empty());
                }
            }
            CanvasOp::UpsertDeck { deck } => match doc.decks.iter_mut().find(|d| d.id == deck.id) {
                Some(slot) => *slot = deck.clone(),
                None => doc.decks.push(deck.clone()),
            },
            CanvasOp::DeleteDeck { id } => doc.decks.retain(|d| &d.id != id),
        }
    }
}

/// Inverse of an ops batch against the document it was applied to.
///
/// Walked front-to-back on a scratch copy (a later op in the same batch may
/// touch state an earlier one changed), inverses collected in reverse order:
/// `apply(doc, ops); apply(doc, invert(doc_before, ops))` restores `doc` up
/// to storage order — an upsert-after-delete re-appends at the end of the
/// vec, which is invisible to rendering (z-order plus id tie-break decides
/// paint order, not vec position) and matches what the server itself would
/// do with the same inverse ops. Deleting a shape that was never there
/// inverts to nothing, exactly as its application is a no-op.
pub fn invert(doc_before: &CanvasDoc, ops: &[CanvasOp]) -> Vec<CanvasOp> {
    let mut doc = doc_before.clone();
    let mut inverses: Vec<CanvasOp> = Vec::new();
    for op in ops {
        let inverse = match op {
            CanvasOp::UpsertShape { shape } => {
                Some(match doc.shapes.iter().find(|s| s.id() == shape.id()) {
                    Some(prev) => CanvasOp::UpsertShape {
                        shape: prev.clone(),
                    },
                    None => CanvasOp::DeleteShape {
                        id: shape.id().to_string(),
                    },
                })
            }
            CanvasOp::DeleteShape { id } => {
                doc.shapes
                    .iter()
                    .find(|s| s.id() == id)
                    .map(|prev| CanvasOp::UpsertShape {
                        shape: prev.clone(),
                    })
            }
            // The inverse restores the timeline only when the op touched it;
            // a document without one inverts to the EMPTY timeline, which
            // the applier stores as none (`Timeline::is_empty`).
            CanvasOp::SetDocMeta { timeline, .. } => Some(CanvasOp::SetDocMeta {
                title: doc.title.clone(),
                timeline: timeline.is_some().then(|| doc.timeline.unwrap_or_default()),
            }),
            CanvasOp::UpsertDeck { deck } => {
                Some(match doc.decks.iter().find(|d| d.id == deck.id) {
                    Some(prev) => CanvasOp::UpsertDeck { deck: prev.clone() },
                    None => CanvasOp::DeleteDeck {
                        id: deck.id.clone(),
                    },
                })
            }
            CanvasOp::DeleteDeck { id } => doc
                .decks
                .iter()
                .find(|d| &d.id == id)
                .map(|prev| CanvasOp::UpsertDeck { deck: prev.clone() }),
        };
        inverses.extend(inverse);
        apply_local(&mut doc, std::slice::from_ref(op));
    }
    inverses.reverse();
    inverses
}

/// One undoable edit: the ops that made it and the ops that unmake it.
#[derive(Debug, Clone, PartialEq)]
struct UndoEntry {
    pub redo_ops: Vec<CanvasOp>,
    pub undo_ops: Vec<CanvasOp>,
}

/// Per-open-canvas, per-client undo history (never persisted, never synced).
///
/// Undone edits move to the redo side; a fresh edit clears the redo side —
/// the universal branch-discard model. Capped at [`UNDO_CAP`] entries,
/// oldest first out.
#[derive(Debug, Default)]
pub struct UndoStack {
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
}

impl UndoStack {
    pub fn new() -> Self {
        Self::default()
    }

    /// A collaborator's new revision invalidates inverse operations in both directions.
    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Record a fresh edit. Clears the redo branch.
    pub fn record(&mut self, redo_ops: Vec<CanvasOp>, undo_ops: Vec<CanvasOp>) {
        self.redo.clear();
        self.undo.push(UndoEntry { redo_ops, undo_ops });
        if self.undo.len() > UNDO_CAP {
            self.undo.remove(0);
        }
    }

    /// Step back: returns the ops that unmake the newest edit.
    pub fn undo(&mut self) -> Option<Vec<CanvasOp>> {
        let entry = self.undo.pop()?;
        let ops = entry.undo_ops.clone();
        self.redo.push(entry);
        Some(ops)
    }

    /// Step forward again: returns the ops that remake the newest undone edit.
    pub fn redo(&mut self) -> Option<Vec<CanvasOp>> {
        let entry = self.redo.pop()?;
        let ops = entry.redo_ops.clone();
        self.undo.push(entry);
        Some(ops)
    }
}

/// Single-flight batching for `canvas.apply`.
///
/// At most one batch is on the wire; ops committed meanwhile accumulate and
/// leave as one batch on the next ack. The queue holds ops only — the base
/// revision is read from the doc signal at send time (module doc).
#[derive(Debug, Default)]
pub struct SendQueue {
    inflight: Option<Vec<CanvasOp>>,
    queued: Vec<CanvasOp>,
}

impl SendQueue {
    pub fn inflight(&self) -> Option<&[CanvasOp]> {
        self.inflight.as_deref()
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Hand ops to the queue. `Some(batch)` means "send this now"; `None`
    /// means a batch is already in flight and these ops will ride the next
    /// one.
    pub fn push(&mut self, mut ops: Vec<CanvasOp>) -> Option<Vec<CanvasOp>> {
        if self.inflight.is_some() {
            self.queued.append(&mut ops);
            None
        } else {
            self.inflight = Some(ops.clone());
            Some(ops)
        }
    }

    /// The in-flight batch landed. `Some(batch)` is the next one to send.
    pub fn on_ack(&mut self) -> Option<Vec<CanvasOp>> {
        self.inflight = None;
        if self.queued.is_empty() {
            return None;
        }
        let batch = std::mem::take(&mut self.queued);
        self.inflight = Some(batch.clone());
        Some(batch)
    }

    /// Conflict path: collapse everything pending — the refused in-flight
    /// batch first, then the queued ops, original order — into one new
    /// in-flight batch, returned for replay + resend.
    pub fn recover(&mut self) -> Option<Vec<CanvasOp>> {
        let mut all = self.inflight.take().unwrap_or_default();
        all.append(&mut self.queued);
        if all.is_empty() {
            return None;
        }
        self.inflight = Some(all.clone());
        Some(all)
    }

    /// Drop everything — the giving-up path (non-conflict refusal, canvas
    /// closed mid-flight). The caller refetches server truth right after.
    pub fn clear(&mut self) -> Option<Vec<CanvasOp>> {
        self.inflight = None;
        self.queued.clear();
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::canvas::{Deck, FracIndex, Shape, ShapeCommon, ShapeStyle, Timeline};
    use std::path::Path;

    fn note(id: &str, x: f64) -> Shape {
        Shape::Note {
            common: ShapeCommon {
                id: id.to_string(),
                x,
                y: 0.0,
                w: 100.0,
                h: 100.0,
                z: FracIndex::first(),
                parent_id: None,
                reveal: None,
            },
            style: ShapeStyle::default(),
            text: String::new(),
        }
    }

    fn doc_with(shapes: Vec<Shape>, decks: Vec<Deck>) -> CanvasDoc {
        CanvasDoc {
            id: "cv-1".to_string(),
            title: "t".to_string(),
            owner_user_id: None,
            project_id: None,
            revision: 1,
            shapes,
            decks,
            created_at_ms: 0,
            updated_at_ms: 0,
            timeline: None,
        }
    }

    fn upsert(shape: Shape) -> CanvasOp {
        CanvasOp::UpsertShape { shape }
    }

    /// Storage order is not semantic (rendering sorts by z + id), so
    /// round-trip equality is judged with shapes and decks sorted by id.
    fn canonical(mut d: CanvasDoc) -> CanvasDoc {
        d.shapes.sort_by(|a, b| a.id().cmp(b.id()));
        d.decks.sort_by(|a, b| a.id.cmp(&b.id));
        d
    }

    // ---- apply_local ↔ server semantics -----------------------------------

    /// `s[..end]` where `end` closes the first `{` in `s`; `None` when the
    /// braces never balance.
    fn balanced_block(s: &str) -> Option<&str> {
        let open = s.find('{')?;
        let mut depth = 0i32;
        for (i, c) in s[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&s[..open + i + 1]);
                    }
                }
                _ => {}
            }
        }
        None
    }

    /// Extract the `for op in ops { … }` loop inside `fn <name>` that
    /// mutates `doc`, whitespace-normalized so formatting differences are
    /// invisible and token differences are not.
    ///
    /// "The one that touches `doc`", not "the first one after the `fn`
    /// line": the server's `apply_ops` grew a second `for op in ops` loop
    /// AHEAD of the mutation (it simulates the batch on a side set of ids
    /// for the shape cap), and an extractor keyed on the first loop compared
    /// that simulation against the Panel's mutation and reported drift where
    /// there was none — a guard that only recognises the shape it was
    /// written against (§3). The search is also bounded to the function's
    /// own body, so a loop in whatever `fn` follows can never be picked.
    fn mutation_loop(src: &str, fn_name: &str) -> String {
        let src = src.replace('\r', "");
        let fn_pos = src
            .find(&format!("fn {fn_name}"))
            .unwrap_or_else(|| panic!("fn {fn_name} not found"));
        let body = balanced_block(&src[fn_pos..])
            .unwrap_or_else(|| panic!("unbalanced braces in fn {fn_name}"));
        let mut loops = Vec::new();
        let mut rest = body;
        while let Some(pos) = rest.find("for op in ops") {
            let block = balanced_block(&rest[pos..])
                .unwrap_or_else(|| panic!("unbalanced braces in a loop of fn {fn_name}"));
            if block.contains("doc.") {
                loops.push(block.split_whitespace().collect::<Vec<_>>().join(" "));
            }
            rest = &rest[pos + block.len()..];
        }
        match loops.len() {
            1 => loops.remove(0),
            0 => panic!("fn {fn_name} has no `for op in ops` loop that mutates `doc`"),
            n => panic!(
                "fn {fn_name} has {n} `for op in ops` loops that touch `doc` — \
                 the pin cannot tell which one is the mirror"
            ),
        }
    }

    /// The extractor's own falsifying arm: a simulation loop ahead of the
    /// mutation must be skipped, and the search must stop at the function's
    /// closing brace. Against the previous first-loop extractor this reads
    /// the simulation loop and fails.
    #[test]
    fn mutation_loop_skips_a_leading_simulation_loop_and_stops_at_the_fn_end() {
        let src = "\
fn apply_ops(doc: &mut Doc, ops: &[Op]) {
    let mut simulated = set();
    for op in ops {
        match op { Op::A => { simulated.insert(1); } _ => {} }
    }
    for op in ops {
        match op { Op::A => doc.push(1), Op::B => doc.pop() }
    }
}
fn other(doc: &mut Doc, ops: &[Op]) {
    for op in ops { doc.other(op) }
}
";
        assert_eq!(
            mutation_loop(src, "apply_ops"),
            "for op in ops { match op { Op::A => doc.push(1), Op::B => doc.pop() } }"
        );
    }

    /// Two loops that both touch `doc` are not a pin the test can apply
    /// silently — it must refuse, not pick one.
    #[test]
    #[should_panic(expected = "cannot tell which one is the mirror")]
    fn mutation_loop_refuses_an_ambiguous_function() {
        let src = "\
fn apply_ops(doc: &mut Doc, ops: &[Op]) {
    for op in ops { doc.a(op) }
    for op in ops { doc.b(op) }
}
";
        let _ = mutation_loop(src, "apply_ops");
    }

    /// The Panel's `apply_local` loop and the server's `validate::apply_ops`
    /// loop are token-identical. This is the drift pin the module doc
    /// promises: the Panel cannot call the server's function (no `alephcore`
    /// dependency), so the semantics are mirrored — and a mirror without a
    /// comparison test is two truths waiting to diverge (§0).
    #[test]
    fn apply_local_matches_the_server_apply_ops_loop_verbatim() {
        let server_path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/canvas/validate.rs");
        let server = std::fs::read_to_string(&server_path).unwrap_or_else(|e| {
            panic!(
                "cannot read {} — if the server moved its ops semantics, \
                 update this pin, not just the path: {e}",
                server_path.display()
            )
        });
        let server_loop = mutation_loop(&server, "apply_mutations");
        let panel_loop = mutation_loop(include_str!("canvas_ops.rs"), "apply_local");
        assert_eq!(
            server_loop, panel_loop,
            "apply_local has drifted from src/canvas/validate.rs::apply_ops — \
             the two mutation loops must stay token-identical"
        );
    }

    // ---- invert ------------------------------------------------------------

    #[test]
    fn invert_of_a_fresh_upsert_is_a_delete() {
        let doc = doc_with(vec![], vec![]);
        let ops = vec![upsert(note("a", 0.0))];
        let inv = invert(&doc, &ops);
        assert_eq!(inv, vec![CanvasOp::DeleteShape { id: "a".into() }]);
    }

    #[test]
    fn invert_of_an_overwrite_restores_the_previous_shape() {
        let doc = doc_with(vec![note("a", 1.0)], vec![]);
        let ops = vec![upsert(note("a", 99.0))];
        let inv = invert(&doc, &ops);
        assert_eq!(inv, vec![upsert(note("a", 1.0))]);
    }

    #[test]
    fn invert_of_a_delete_restores_and_of_a_missing_delete_is_nothing() {
        let doc = doc_with(vec![note("a", 1.0)], vec![]);
        let inv = invert(
            &doc,
            &[
                CanvasOp::DeleteShape { id: "a".into() },
                CanvasOp::DeleteShape { id: "ghost".into() },
            ],
        );
        // The missing delete contributes no inverse; the real one restores.
        assert_eq!(inv, vec![upsert(note("a", 1.0))]);
    }

    #[test]
    fn invert_walks_the_batch_in_order_so_later_ops_see_earlier_effects() {
        // Upsert a fresh shape, then overwrite it in the same batch: the
        // second op's inverse must restore the *first* op's value, and the
        // reversed order must delete last.
        let doc = doc_with(vec![], vec![]);
        let ops = vec![upsert(note("a", 1.0)), upsert(note("a", 2.0))];
        let inv = invert(&doc, &ops);
        assert_eq!(
            inv,
            vec![
                upsert(note("a", 1.0)),
                CanvasOp::DeleteShape { id: "a".into() }
            ]
        );
    }

    #[test]
    fn invert_restores_title_and_decks() {
        let deck = Deck {
            id: "d1".to_string(),
            title: "old deck".to_string(),
            frame_ids: vec!["f1".to_string()],
        };
        let doc = doc_with(vec![], vec![deck.clone()]);
        let ops = vec![
            CanvasOp::SetDocMeta {
                title: "new".into(),
                timeline: Some(Timeline {
                    total_ms: Some(3_000),
                    hold_ms: 0,
                }),
            },
            CanvasOp::UpsertDeck {
                deck: Deck {
                    id: "d1".to_string(),
                    title: "renamed".to_string(),
                    frame_ids: vec![],
                },
            },
            CanvasOp::DeleteDeck { id: "d1".into() },
        ];
        let mut after = doc.clone();
        apply_local(&mut after, &ops);
        apply_local(&mut after, &invert(&doc, &ops));
        assert_eq!(canonical(after), canonical(doc));
    }

    /// The plan's property test: apply(invert) round-trips random op
    /// sequences. Deterministic LCG (the viewport.rs idiom — no rand dep).
    #[test]
    fn apply_then_apply_inverse_round_trips_random_op_sequences() {
        fn lcg(seed: &mut u64) -> u64 {
            *seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            *seed >> 33
        }
        let ids = ["a", "b", "c", "d", "e"];
        let deck_ids = ["d1", "d2"];
        let mut seed = 0x1234_5678_9abc_def0u64;
        for _case in 0..300 {
            // Random initial doc.
            let mut shapes = Vec::new();
            for id in ids {
                if lcg(&mut seed).is_multiple_of(2) {
                    shapes.push(note(id, (lcg(&mut seed) % 1000) as f64));
                }
            }
            let mut decks = Vec::new();
            for id in deck_ids {
                if lcg(&mut seed).is_multiple_of(2) {
                    decks.push(Deck {
                        id: id.to_string(),
                        title: format!("t{}", lcg(&mut seed) % 10),
                        frame_ids: vec![],
                    });
                }
            }
            let before = doc_with(shapes, decks);

            // Random op sequence.
            let len = 1 + (lcg(&mut seed) % 15) as usize;
            let mut ops = Vec::with_capacity(len);
            for _ in 0..len {
                let op = match lcg(&mut seed) % 5 {
                    0 => upsert(note(
                        ids[(lcg(&mut seed) as usize) % ids.len()],
                        (lcg(&mut seed) % 1000) as f64,
                    )),
                    1 => CanvasOp::DeleteShape {
                        id: ids[(lcg(&mut seed) as usize) % ids.len()].to_string(),
                    },
                    2 => CanvasOp::SetDocMeta {
                        title: format!("title{}", lcg(&mut seed) % 7),
                        // Untouched / set / cleared (the empty timeline) —
                        // all three arms of the applier's timeline rule.
                        timeline: match lcg(&mut seed) % 3 {
                            0 => None,
                            1 => Some(Timeline {
                                total_ms: Some(1_000 * (lcg(&mut seed) % 5) as u32),
                                hold_ms: 0,
                            }),
                            _ => Some(Timeline::default()),
                        },
                    },
                    3 => CanvasOp::UpsertDeck {
                        deck: Deck {
                            id: deck_ids[(lcg(&mut seed) as usize) % deck_ids.len()].to_string(),
                            title: format!("deck{}", lcg(&mut seed) % 7),
                            frame_ids: vec![format!("f{}", lcg(&mut seed) % 3)],
                        },
                    },
                    _ => CanvasOp::DeleteDeck {
                        id: deck_ids[(lcg(&mut seed) as usize) % deck_ids.len()].to_string(),
                    },
                };
                ops.push(op);
            }

            let inv = invert(&before, &ops);
            let mut doc = before.clone();
            apply_local(&mut doc, &ops);
            apply_local(&mut doc, &inv);
            assert_eq!(
                canonical(doc),
                canonical(before),
                "round-trip failed for ops: {ops:?}"
            );
        }
    }

    // ---- UndoStack ---------------------------------------------------------

    #[test]
    fn undo_then_redo_round_trips_and_a_fresh_edit_clears_the_redo_branch() {
        let mut stack = UndoStack::new();
        let redo_a = vec![upsert(note("a", 1.0))];
        let undo_a = vec![CanvasOp::DeleteShape { id: "a".into() }];
        stack.record(redo_a.clone(), undo_a.clone());

        assert_eq!(stack.undo(), Some(undo_a.clone()));
        assert_eq!(stack.redo(), Some(redo_a.clone()));
        assert_eq!(stack.redo(), None, "nothing further to redo");

        // Undo again, then record a fresh edit: the redo branch is discarded.
        assert_eq!(stack.undo(), Some(undo_a));
        stack.record(vec![upsert(note("b", 2.0))], vec![]);
        assert_eq!(stack.redo(), None, "a fresh edit discards the redo branch");
    }

    #[test]
    fn the_undo_stack_caps_at_200_dropping_the_oldest() {
        let mut stack = UndoStack::new();
        for i in 0..(UNDO_CAP + 5) {
            stack.record(
                vec![],
                vec![CanvasOp::DeleteShape {
                    id: format!("s{i}"),
                }],
            );
        }
        let mut popped = 0;
        let mut last = None;
        while let Some(ops) = stack.undo() {
            popped += 1;
            last = Some(ops);
        }
        assert_eq!(popped, UNDO_CAP, "history must cap at {UNDO_CAP}");
        // The oldest surviving entry is #5 — entries 0..5 fell off the front.
        assert_eq!(last, Some(vec![CanvasOp::DeleteShape { id: "s5".into() }]));
    }

    // ---- SendQueue ---------------------------------------------------------

    #[test]
    fn the_queue_is_single_flight_and_acks_promote_queued_ops_in_order() {
        let mut q = SendQueue::new();
        let first = vec![upsert(note("a", 1.0))];
        assert_eq!(
            q.push(first.clone()),
            Some(first),
            "an idle queue sends immediately"
        );

        // While in flight, further ops queue instead of sending.
        assert_eq!(q.push(vec![upsert(note("b", 2.0))]), None);
        assert_eq!(q.push(vec![CanvasOp::DeleteShape { id: "a".into() }]), None);

        // The ack promotes everything queued, in commit order, as one batch.
        let next = q.on_ack().expect("queued ops must go out on ack");
        assert_eq!(
            next,
            vec![
                upsert(note("b", 2.0)),
                CanvasOp::DeleteShape { id: "a".into() }
            ]
        );
        assert_eq!(q.on_ack(), None, "nothing further after the last ack");
        // And the queue is idle again.
        let again = vec![upsert(note("c", 3.0))];
        assert_eq!(q.push(again.clone()), Some(again));
    }

    #[test]
    fn recover_collapses_the_refused_batch_and_the_queue_in_order() {
        let mut q = SendQueue::new();
        let refused = vec![upsert(note("a", 1.0))];
        assert!(q.push(refused).is_some());
        assert!(q.push(vec![upsert(note("b", 2.0))]).is_none());

        let replay = q.recover().expect("pending ops must be recoverable");
        assert_eq!(
            replay,
            vec![upsert(note("a", 1.0)), upsert(note("b", 2.0))],
            "refused batch first, queued ops after — the original order"
        );
        // The collapsed batch is the new in-flight batch: its ack drains it.
        assert_eq!(q.on_ack(), None);
        assert_eq!(q.recover(), None, "nothing pending after the ack");
    }

    #[test]
    fn clear_drops_everything_pending() {
        let mut q = SendQueue::new();
        assert!(q.push(vec![upsert(note("a", 1.0))]).is_some());
        assert!(q.push(vec![upsert(note("b", 2.0))]).is_none());
        assert_eq!(q.clear(), None);
        assert_eq!(q.recover(), None, "cleared means gone");
    }
}
