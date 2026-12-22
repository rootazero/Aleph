//! Only the ledger is durable. A live viewer and an explicit play are required
//! in this Core generation, including after a retry of a successful play.
use super::{
    trade::{simulation, SimulationLedger, TradeCommand},
    Action, WorkbenchError,
};
use aleph_protocol::workbench::{
    trade::{Amount, OrderKind, Units},
    Body, Document, ResourceKey, Revision,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TradeRequest {
    pub key: ResourceKey,
    pub request_id: String,
    pub base_revision: Revision,
    pub dataset_id: String,
    pub cursor: u64,
    pub command: UserCommand,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum UserCommand {
    Create {
        csv: String,
        initial_cash: Amount,
    },
    Place {
        symbol: String,
        quantity: Units,
        kind: OrderKind,
    },
    Cancel {
        id: u64,
    },
    Advance {},
    Play {},
    Pause {},
}

impl TradeRequest {
    pub(super) fn action(&self) -> Action {
        if matches!(self.command, UserCommand::Create { .. }) {
            Action::Create
        } else {
            Action::Edit
        }
    }

    pub(super) fn apply(
        self,
        current: Option<Document>,
        has_viewer: impl FnOnce() -> bool,
    ) -> Result<Document, WorkbenchError> {
        use UserCommand::*;
        if let Create { csv, initial_cash } = self.command {
            if let Some(old) = current {
                return Err(WorkbenchError::Conflict {
                    current: old.revision,
                });
            }
            if self.base_revision != Revision(0) || self.cursor != 0 {
                return Err(WorkbenchError::Invalid);
            }
            return Ok(Document {
                key: self.key,
                revision: Revision(0),
                body: Body::Simulation(simulation(&self.dataset_id, csv.as_bytes(), initial_cash)?),
            });
        }
        let mut doc = current.ok_or(WorkbenchError::NotFound)?;
        let Body::Simulation(sim) = &mut doc.body else {
            return Err(WorkbenchError::Invalid);
        };
        if doc.revision != self.base_revision
            || sim.source != self.dataset_id
            || sim.cursor != self.cursor
        {
            return Err(WorkbenchError::Conflict {
                current: doc.revision,
            });
        }
        sim.apply(match self.command {
            Place {
                symbol,
                quantity,
                kind,
            } => {
                if !sim.bars[..sim.cursor as usize]
                    .iter()
                    .any(|bar| bar.symbol == symbol)
                {
                    return Err(WorkbenchError::Invalid);
                }
                TradeCommand::Place {
                    symbol,
                    quantity,
                    kind,
                }
            }
            Cancel { id } => TradeCommand::Cancel(id),
            Advance {} => TradeCommand::Advance,
            Play {} if has_viewer() => TradeCommand::Play,
            Pause {} => TradeCommand::Pause,
            _ => return Err(WorkbenchError::Invalid),
        })?;
        sim.playing = false;
        Ok(doc)
    }
}

#[derive(Clone)]
pub(crate) struct Clock {
    pub generation: u64,
    pub cursor: u64,
    pub stop: CancellationToken,
}

#[derive(Clone, Default)]
pub(crate) struct Playback {
    viewers: Arc<Mutex<HashMap<ResourceKey, HashMap<String, usize>>>>,
    clocks: Arc<Mutex<HashMap<ResourceKey, Clock>>>,
}

pub(crate) struct ViewerLease {
    playback: Playback,
    key: ResourceKey,
    connection: String,
}
impl Drop for ViewerLease {
    fn drop(&mut self) {
        let mut viewers = self.playback.viewers.lock().unwrap();
        let connections = viewers.get_mut(&self.key).unwrap();
        let count = connections.get_mut(&self.connection).unwrap();
        *count -= 1;
        if *count == 0 {
            connections.remove(&self.connection);
        }
        if connections.is_empty() {
            viewers.remove(&self.key);
            self.playback.pause(&self.key);
        }
    }
}

impl Playback {
    pub fn attach(&self, key: ResourceKey, connection: String) -> ViewerLease {
        *self
            .viewers
            .lock()
            .unwrap()
            .entry(key.clone())
            .or_default()
            .entry(connection.clone())
            .or_default() += 1;
        ViewerLease {
            playback: self.clone(),
            key,
            connection,
        }
    }
    pub fn start(&self, key: &ResourceKey, cursor: u64) -> Option<Clock> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let viewers = self.viewers.lock().unwrap();
        viewers.get(key)?;
        let mut clocks = self.clocks.lock().unwrap();
        if clocks.contains_key(key) {
            return None;
        }
        let clock = Clock {
            generation: NEXT.fetch_add(1, Ordering::Relaxed),
            cursor,
            stop: CancellationToken::new(),
        };
        clocks.insert(key.clone(), clock.clone());
        Some(clock)
    }
    pub fn pause(&self, key: &ResourceKey) {
        if let Some(clock) = self.clocks.lock().unwrap().remove(key) {
            clock.stop.cancel()
        }
    }
    pub fn pause_generation(&self, key: &ResourceKey, generation: u64) -> bool {
        let mut clocks = self.clocks.lock().unwrap();
        if clocks.get(key).is_some_and(|c| c.generation == generation) {
            clocks.remove(key).unwrap().stop.cancel();
            true
        } else {
            false
        }
    }
    pub fn clock(&self, key: &ResourceKey) -> Option<Clock> {
        self.clocks.lock().unwrap().get(key).cloned()
    }
    pub fn current(&self, key: &ResourceKey, generation: u64, cursor: u64) -> bool {
        self.clock(key)
            .is_some_and(|clock| clock.generation == generation && clock.cursor == cursor)
    }
    pub fn advanced(&self, key: &ResourceKey, next: Option<u64>) {
        if let Some(cursor) = next {
            if let Some(clock) = self.clocks.lock().unwrap().get_mut(key) {
                clock.cursor = cursor;
            }
        } else {
            self.pause(key);
        }
    }
}
#[cfg(test)]
pub(crate) static WRITE_WAIT: std::sync::OnceLock<tokio::sync::Notify> = std::sync::OnceLock::new();
#[cfg(test)]
pub(crate) fn observe_contention(store: &super::Store) {
    if WRITE_WAIT.get().is_some() {
        store
            .db
            .busy_handler(Some(|attempt| {
                WRITE_WAIT.get().unwrap().notify_one();
                std::thread::sleep(std::time::Duration::from_millis(5));
                attempt < 1000
            }))
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::{Access, Action, Command, Commit, Store};
    use aleph_protocol::workbench::{
        trade::{OrderStatus, Simulation},
        Body, ResourceKind,
    };
    use serde_json::{json, Value};
    fn key() -> ResourceKey {
        ResourceKey {
            session: "s".into(),
            id: "a".into(),
            kind: ResourceKind::Simulation,
        }
    }
    fn owner() -> Access {
        Access {
            session: "s".into(),
            subject: "o".into(),
            project: None,
            actions: [Action::Read, Action::Edit, Action::Create].into(),
        }
    }
    fn request(rev: u64, cursor: u64, command: Value) -> TradeRequest {
        serde_json::from_value(json!({"key":key(),"request_id":command.to_string(),"dataset_id":"example","base_revision":Revision(rev),"cursor":cursor,"command":command})).unwrap()
    }
    fn setup(db: &mut Store) {
        for req in [
            request(
                0,
                0,
                json!({"type":"create","csv":include_str!("../../qa/workbench/market.csv"),"initial_cash":"100"}),
            ),
            request(
                1,
                2,
                json!({"type":"place","symbol":"AAA","quantity":"1","kind":{"kind":"market_buy","budget":"10"}}),
            ),
        ] {
            db.trade(&owner(), req, || false, || Ok(())).unwrap();
        }
    }
    fn read(db: &Store) -> Simulation {
        let Body::Simulation(sim) = db.get(&owner(), &key()).unwrap().body else {
            panic!()
        };
        sim
    }
    #[test]
    fn market_status_uses_uncut_bars_without_exposing_them() {
        let mut db = Store::open(":memory:").unwrap();
        setup(&mut db);
        for (rev, cursor, waiting) in [(2, 2, false), (3, 3, false), (4, 5, true)] {
            let (doc, exhausted) = db.get_with_market_status(&owner(), &key()).unwrap();
            assert_eq!(exhausted, waiting);
            let Body::Simulation(sim) = doc.body else {
                panic!()
            };
            assert_eq!(sim.bars.len() as u64, cursor);
            if !waiting {
                let mut next = request(rev, cursor, json!({"type":"advance"}));
                next.request_id = format!("step-{rev}");
                db.trade(&owner(), next, || false, || Ok(())).unwrap();
            }
        }
    }

    #[test]
    fn cancel_races_advance() {
        for cancel_first in [false, true] {
            let mut db = Store::open(":memory:").unwrap();
            setup(&mut db);
            let mut actions = [
                request(2, 2, json!({"type":"advance"})),
                request(2, 2, json!({"type":"cancel","id":1})),
            ];
            if cancel_first {
                actions.reverse()
            }
            let [first, late] = actions;
            db.trade(&owner(), first, || false, || Ok(())).unwrap();
            assert!(matches!(
                db.trade(&owner(), late, || false, || Ok(())),
                Err(WorkbenchError::Conflict { .. })
            ));
            let sim = read(&db);
            let filled = sim.fills.len() == 1;
            let cancelled = sim.orders[0].status == OrderStatus::Cancelled;
            assert_ne!(filled, cancelled);
            assert_eq!(cancelled, cancel_first);
            assert_eq!(sim.bars.len() as u64, sim.cursor);
        }
    }
    #[test]
    fn replay_after_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        let mut db = Store::open(&path).unwrap();
        setup(&mut db);
        let req = request(2, 2, json!({"type":"advance"}));
        db.trade(&owner(), req.clone(), || false, || Ok(()))
            .unwrap();
        db.trade(
            &owner(),
            request(3, 3, json!({"type":"play"})),
            || true,
            || Ok(()),
        )
        .unwrap();
        let before_restart = read(&db);
        drop(db);
        let mut db = Store::open(path).unwrap();
        assert!(matches!(
            db.trade(&owner(), req.clone(), || false, || Ok(())),
            Ok((Commit::Replay(_), _))
        ));
        let after_restart = read(&db);
        assert_eq!(after_restart.fills, before_restart.fills);
        assert!(!after_restart.playing);
        let mut other = owner();
        other.subject = "different".into();
        assert!(db
            .receipt(&other, &key(), &req.request_id)
            .unwrap()
            .is_none());
    }
    #[test]
    fn agent_cannot_place() {
        assert!(serde_json::from_value::<Command>(
            json!({"action":"trade","command":{"type":"place"}})
        )
        .is_err());
        for command in [
            json!({"type":"tick"}),
            json!({"type":"advance","generation":1}),
            json!({"type":"create","csv":"","initial_cash":"1","fills":[]}),
        ] {
            assert!(serde_json::from_value::<UserCommand>(command).is_err());
        }
    }
    #[test]
    fn last_viewer_pauses() {
        let p = Playback::default();
        let a = p.attach(key(), "ipc".into());
        let b = p.attach(key(), "ipc".into());
        let clock = p.start(&key(), 2).unwrap();
        assert!(p.start(&key(), 2).is_none());
        let active_clocks = p.clocks.lock().unwrap().len();
        assert_eq!(active_clocks, 1);
        drop(a);
        assert!(!clock.stop.is_cancelled());
        drop(b);
        assert!(clock.stop.is_cancelled());
        assert!(p.start(&key(), 2).is_none());
    }
    #[test]
    fn pause_invalidates_queued_tick() {
        let p = Playback::default();
        let _a = p.attach(key(), "ipc".into());
        let old = p.start(&key(), 2).unwrap();
        let paused_cursor = 2;
        p.pause(&key());
        let _new = p.start(&key(), 2).unwrap();
        assert!(!p.current(&key(), old.generation, paused_cursor));
        let cursor_after_late_tick = p.clocks.lock().unwrap()[&key()].cursor;
        assert_eq!(cursor_after_late_tick, paused_cursor);
    }
}
