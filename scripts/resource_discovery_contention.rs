use std::cell::RefCell;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Order {
    WriterFirst,
    ReaderFirst,
    Between,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Initial,
    ScanReady,
    Held,
    Blocked,
}

pub struct Gate {
    order: Order,
    state: Mutex<Option<Phase>>,
    changed: Condvar,
}

impl Gate {
    pub fn new(order: Order) -> Arc<Self> {
        Arc::new(Self {
            order,
            state: Mutex::new(Some(Phase::Initial)),
            changed: Condvar::new(),
        })
    }
    fn signal(&self, phase: Phase) {
        let mut state = self.state.lock().unwrap();
        if let Some(old) = *state {
            *state = Some(old.max(phase));
        }
        self.changed.notify_all();
    }
    fn cancel(&self) {
        *self.state.lock().unwrap() = None;
        self.changed.notify_all();
    }
    fn wait(&self, phase: Phase) -> Result<(), &'static str> {
        self.wait_started(phase, || {})
    }
    fn wait_started(&self, phase: Phase, started: impl FnOnce()) -> Result<(), &'static str> {
        let guard = self.state.lock().unwrap();
        started();
        let (state, _) = self
            .changed
            .wait_timeout_while(guard, Duration::from_secs(5), |s| {
                s.is_some_and(|current| current < phase)
            })
            .unwrap();
        match *state {
            Some(current) if current >= phase => Ok(()),
            Some(_) => Err("gate timed out"),
            None => Err("peer failed"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Lock {
    pub site: &'static str,
    pub request: u64,
    pub acquired: u64,
    pub before: u64,
    pub after: u64,
    pub revision: u64,
    pub inspected: usize,
    pub committed: u64,
    pub blocked: u64,
    pub pause: u64,
}

#[derive(Default)]
struct Run {
    gate: Option<Arc<Gate>>,
    start: Option<u64>,
    locks: Vec<Lock>,
}
thread_local! { static RUN: RefCell<Run> = RefCell::new(Run::default()); }

pub(crate) fn now() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_nanos() as u64
}

pub fn start(gate: Option<Arc<Gate>>) {
    RUN.with_borrow_mut(|r| {
        r.locks.clear();
        r.locks.reserve(5);
        r.gate = gate;
        r.start = Some(now());
    });
}

pub struct CancelOnPanic(pub Arc<Gate>);
impl Drop for CancelOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.cancel();
        }
    }
}

pub fn begin(site: &'static str, would_block: impl FnOnce() -> bool) -> Lock {
    let mut event = Lock {
        site,
        ..Default::default()
    };
    RUN.with_borrow(|r| {
        let Some(gate) = &r.gate else { return };
        let writer = site == "write";
        let first = r.locks.is_empty();
        let t = now();
        let probe = match gate.order {
            Order::WriterFirst => !writer && first,
            Order::ReaderFirst => writer,
            Order::Between if writer => {
                gate.wait(Phase::ScanReady).unwrap();
                false
            }
            Order::Between if site == "scan" => {
                gate.signal(Phase::ScanReady);
                true
            }
            Order::Between => false,
        };
        if probe {
            gate.wait(Phase::Held).unwrap();
            event.request = now();
            assert!(would_block(), "peer did not hold the registry lock");
            event.blocked = now();
            gate.signal(Phase::Blocked);
        }
        event.pause = now() - t;
    });
    if event.request == 0 {
        event.request = now();
    }
    event
}

impl Lock {
    pub fn acquired(&mut self, revision: u64, inspected: usize) {
        self.acquired = now();
        self.revision = revision;
        self.inspected = inspected;
        RUN.with_borrow(|r| {
            if let Some(gate) = &r.gate {
                let hold = match gate.order {
                    Order::ReaderFirst => self.site == "scan",
                    _ => self.site == "write",
                };
                if hold {
                    let t = now();
                    gate.signal(Phase::Held);
                    gate.wait(Phase::Blocked).unwrap();
                    self.pause += now() - t;
                }
            }
        });
    }
    pub fn commit(&mut self, revision: u64) {
        self.committed = now();
        self.revision = revision;
    }
    pub fn release(mut self, guard: impl Sized) {
        self.before = now();
        drop(guard);
        self.after = now();
        RUN.with_borrow_mut(|r| {
            if r.start.is_some() {
                r.locks.push(self);
            }
        });
    }
}

pub fn finish(case: &str, sample: usize) -> Vec<Lock> {
    RUN.with_borrow_mut(|r| {
        let end = now();
        let id = format!("{}:{:?}", std::process::id(), std::thread::current().id());
        for (index, l) in r.locks.iter().enumerate() {
            println!(
                "LOCK,{case},{sample},{id},{index},{},{},{},{},{},{},{},{},{},{},{},{}",
                l.site,
                r.start.expect("recording started"),
                l.request,
                l.acquired,
                l.before,
                l.after,
                l.revision,
                l.inspected,
                l.committed,
                l.blocked,
                l.pause,
                end
            );
        }
        r.start = None;
        r.gate = None;
        std::mem::take(&mut r.locks)
    })
}

pub fn ordered(events: &[Lock], order: Order) -> bool {
    let Some((writer, reads)) = events.split_last() else {
        return false;
    };
    let Some(scan) = reads.last() else {
        return false;
    };
    let (holder, peer) = match order {
        Order::WriterFirst => (writer, &reads[0]),
        Order::ReaderFirst => (scan, writer),
        Order::Between => (writer, scan),
    };
    writer.site == "write"
        && scan.site == "scan"
        && events
            .iter()
            .all(|l| l.request <= l.acquired && l.acquired <= l.before && l.before <= l.after)
        && reads.windows(2).all(|w| w[0].after <= w[1].request)
        && holder.acquired <= peer.request
        && peer.request <= peer.blocked
        && peer.blocked < holder.before
        && holder.before <= peer.acquired
        && writer.acquired <= writer.committed
        && writer.committed <= writer.before
        && (order == Order::ReaderFirst || peer.blocked < writer.committed)
        && (order != Order::Between
            || reads.len() == 1
            || reads[reads.len() - 2].after <= writer.acquired)
}

pub fn matches_batch(revision: u64, payload: u64, expected: u64) -> bool {
    revision == expected && payload == expected
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_peer_wakes_on_panic() {
        let gate = Gate::new(Order::WriterFirst);
        let (ready, waiting) = std::sync::mpsc::channel();
        let (done, outcome) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let waiter = s.spawn(|| {
                let result = gate.wait_started(Phase::Blocked, || ready.send(()).unwrap());
                done.send(result).unwrap();
            });
            let held = gate.clone();
            let peer = s.spawn(move || {
                let gate = held;
                let _cancel = CancelOnPanic(gate.clone());
                waiting.recv_timeout(Duration::from_secs(2)).unwrap();
                // Reacquisition proves the waiter has released the mutex to wait.
                drop(gate.state.lock().unwrap());
                panic!("intentional peer failure");
            });
            assert!(peer.join().is_err());
            assert_eq!(
                outcome.recv_timeout(Duration::from_secs(2)),
                Ok(Err("peer failed"))
            );
            waiter.join().unwrap();
        });
    }

    #[test]
    fn peer_failure_cancels_wait() {
        let gate = Gate::new(Order::WriterFirst);
        std::thread::scope(|s| {
            let waiter = s.spawn(|| gate.wait(Phase::Blocked));
            gate.cancel();
            assert_eq!(waiter.join().unwrap(), Err("peer failed"));
        });
    }

    #[test]
    fn first_clock_tick_is_a_valid_start() {
        start(None);
        RUN.with_borrow_mut(|r| r.start = Some(0));
        let mut event = begin("write", || false);
        event.acquired(0, 0);
        event.release(());
        assert_eq!(finish("origin", 0).len(), 1);
    }

    #[test]
    fn missing_events_are_rejected() {
        assert!(!ordered(&[], Order::WriterFirst));
    }

    #[test]
    fn mixed_payload_is_rejected() {
        assert!(matches_batch(42, 42, 42));
        assert!(!matches_batch(42, 41, 42));
        assert!(!matches_batch(41, 42, 42));
    }
}
