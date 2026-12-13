use aleph_protocol::plan::{PlanChanged, PlanItemStatus, PlanSnapshot, PlanStamp};
use std::collections::HashSet;

#[derive(Clone, Debug, Default)]
pub struct PlanRows {
    indices: Vec<usize>,
    numbers: Vec<usize>,
    done: usize,
    active: Option<usize>,
}

impl PlanRows {
    pub fn new(plan: &PlanSnapshot) -> Self {
        let numbers: Vec<_> = plan
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| item.number.map_or(i + 1, |n| n.get() as usize))
            .collect();
        let mut indices: Vec<_> = (0..plan.total()).collect();
        indices.sort_unstable_by_key(|&i| numbers[i]);
        let active = indices
            .iter()
            .copied()
            .find(|&i| plan.items[i].status == PlanItemStatus::InProgress);
        Self {
            indices,
            numbers,
            active,
            done: plan.done_count(),
        }
    }

    /// Source indices in number order when expanded, or just the lowest-numbered active item.
    pub fn visible(&self, expanded: bool) -> &[usize] {
        if expanded {
            &self.indices
        } else {
            self.active.as_slice()
        }
    }

    pub fn number(&self, source_index: usize) -> usize {
        self.numbers[source_index]
    }

    pub fn total(&self) -> usize {
        self.indices.len()
    }

    pub fn done_count(&self) -> usize {
        self.done
    }
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum PlanEffect {
    Ignore,
    Render,
    /// Start one history read and capture `pending_request()` for its callback.
    Resync,
    /// Keep the last good content. Retry with `Lost` or reconnect and reset.
    Retry,
}

#[derive(Debug)]
pub enum PlanInput {
    Subscribed,
    SubscriptionFailed,
    History {
        request: u64,
        session_key: String,
        plan_stamp: Option<PlanStamp>,
        /// Outer None means missing. Some(None) means explicit null.
        plan: Option<Option<PlanSnapshot>>,
    },
    Change(PlanChanged),
    /// Admit a run before forwarding its legacy tool, trace and terminal frames.
    RunStarted(String),
    Legacy {
        run_id: String,
        completion_seq: Option<u64>,
        plan: PlanSnapshot,
    },
    Terminal {
        run_id: String,
        plan_stamp: Option<PlanStamp>,
        plan: Option<PlanSnapshot>,
    },
    /// A full history read is starting and can also serve any pending correction.
    Read,
    Lost,
    Failed {
        request: u64,
    },
    Disconnected,
    Deleted,
}

#[derive(Debug, Default, Clone)]
enum Subscription {
    #[default]
    Detached,
    Waiting,
    Legacy,
    Subscribed,
    Versioned(PlanStamp),
}

#[derive(Clone, Debug, Default)]
struct HistoryRequest {
    id: u64,
    legacy_changed: bool,
    reread: bool,
    buffered_during_read: bool,
    terminal: Option<PlanStamp>,
}

fn covers(current: &PlanStamp, other: &PlanStamp) -> bool {
    current.instance_id == other.instance_id && current.revision >= other.revision
}

#[derive(Clone, Debug, Default)]
pub struct PlanView {
    session: String,
    generation: u64,
    subscription: Subscription,
    request_id: u64,
    pending: Option<HistoryRequest>,
    buffered: Option<PlanChanged>,
    run: Option<(String, Option<u64>)>,
    retry: bool,
    plan: Option<PlanSnapshot>,
    rows: PlanRows,
}

impl PlanView {
    /// Use a fresh generation for every session switch and reconnect.
    pub fn reset(&mut self, session: String, generation: u64) {
        let same_session = self.session == session;
        *self = Self {
            session,
            generation,
            subscription: Subscription::Waiting,
            plan: if same_session { self.plan.take() } else { None },
            rows: if same_session {
                std::mem::take(&mut self.rows)
            } else {
                PlanRows::default()
            },
            ..Self::default()
        };
    }

    pub fn snapshot(&self) -> Option<&PlanSnapshot> {
        self.plan.as_ref()
    }

    pub fn rows(&self) -> &PlanRows {
        &self.rows
    }

    pub fn is_detached(&self) -> bool {
        matches!(self.subscription, Subscription::Detached)
    }

    pub fn pending_request(&self) -> Option<u64> {
        self.pending.as_ref().map(|p| p.id)
    }

    pub fn needs_retry(&self) -> bool {
        self.retry || matches!(self.subscription, Subscription::Legacy)
    }

    pub fn apply(&mut self, generation: u64, input: PlanInput) -> PlanEffect {
        use PlanEffect::*;
        use PlanInput::*;
        if self.generation != generation {
            return Ignore;
        }
        match input {
            Deleted => {
                *self = Self::default();
                Render
            }
            _ if self.is_detached() => Ignore,
            Disconnected => {
                self.subscription = Subscription::Detached;
                self.buffered = None;
                self.pending = None;
                self.run = None;
                self.fail()
            }
            Subscribed
                if matches!(
                    self.subscription,
                    Subscription::Waiting | Subscription::Legacy
                ) =>
            {
                self.subscription = Subscription::Subscribed;
                self.pending = None;
                self.resync()
            }
            SubscriptionFailed if matches!(self.subscription, Subscription::Waiting) => {
                self.subscription = Subscription::Legacy;
                self.buffered = None;
                self.resync()
            }
            Read => self.start_read(),
            Lost => {
                if let Some(pending) = &mut self.pending {
                    pending.reread = true;
                }
                self.resync()
            }
            Failed { request } if self.pending_request() == Some(request) => {
                self.pending = None;
                self.fail()
            }
            History {
                request,
                session_key,
                plan_stamp,
                plan,
            } if session_key == self.session && self.pending_request() == Some(request) => {
                let pending = self.pending.take().unwrap();
                self.history(plan_stamp, plan, pending)
            }
            Change(event) if event.session_key == self.session => self.change(event),
            Terminal {
                run_id,
                plan_stamp,
                plan,
            } => self.terminal(&run_id, plan_stamp, plan),
            _ if matches!(self.subscription, Subscription::Versioned(_)) => Ignore,
            RunStarted(id) => {
                if !self.run.as_ref().is_some_and(|(run, _)| run == &id) {
                    self.run = Some((id, None));
                }
                Ignore
            }
            Legacy {
                run_id,
                completion_seq,
                plan,
            } => {
                let Some((id, last)) = &mut self.run else {
                    return Ignore;
                };
                if *id != run_id || (last.is_some() && completion_seq <= *last) {
                    return Ignore;
                }
                *last = completion_seq;
                self.legacy(plan)
            }
            _ => Ignore,
        }
    }

    fn terminal(
        &mut self,
        run_id: &str,
        stamp: Option<PlanStamp>,
        plan: Option<PlanSnapshot>,
    ) -> PlanEffect {
        let versioned = matches!(self.subscription, Subscription::Versioned(_));
        if !versioned && !self.run.as_ref().is_some_and(|(id, _)| id == run_id) {
            return PlanEffect::Ignore;
        }
        if stamp.as_ref().is_some_and(|s| self.seen(s)) {
            return PlanEffect::Ignore;
        }
        if let Some(pending) = &mut self.pending {
            match stamp {
                None => pending.reread = true,
                Some(stamp) if !pending.terminal.as_ref().is_some_and(|t| covers(t, &stamp)) => {
                    pending.terminal = Some(stamp);
                }
                _ => {}
            }
        }
        if versioned {
            return self.resync();
        }
        self.run = None;
        plan.map_or(PlanEffect::Ignore, |p| self.legacy(p))
    }

    fn resync(&mut self) -> PlanEffect {
        if self.pending.is_some() {
            return PlanEffect::Ignore;
        }
        self.start_read()
    }

    fn start_read(&mut self) -> PlanEffect {
        if matches!(self.subscription, Subscription::Waiting) {
            return PlanEffect::Ignore;
        }
        // Events before this read no longer race it, but its result must cover the terminal.
        let terminal = self.pending.take().and_then(|request| request.terminal);
        self.request_id += 1;
        self.pending = Some(HistoryRequest {
            id: self.request_id,
            terminal,
            ..HistoryRequest::default()
        });
        PlanEffect::Resync
    }

    fn fail(&mut self) -> PlanEffect {
        self.retry = true;
        PlanEffect::Retry
    }

    fn legacy(&mut self, plan: PlanSnapshot) -> PlanEffect {
        if let Some(request) = &mut self.pending {
            request.legacy_changed = true;
        }
        self.replace(Some(plan))
    }

    fn seen(&self, stamp: &PlanStamp) -> bool {
        matches!(&self.subscription, Subscription::Versioned(current) if covers(current, stamp))
    }

    fn change(&mut self, event: PlanChanged) -> PlanEffect {
        use PlanEffect::*;
        if matches!(self.subscription, Subscription::Legacy) || self.seen(&event.plan_stamp) {
            return Ignore;
        }
        if !valid_numbers(event.plan.as_ref()) {
            return self.fail();
        }
        if let Subscription::Versioned(current) = &self.subscription {
            if event.plan_stamp.instance_id == current.instance_id {
                self.subscription = Subscription::Versioned(event.plan_stamp);
                return self.replace(event.plan);
            }
        }
        if !self
            .buffered
            .as_ref()
            .is_some_and(|old| covers(&old.plan_stamp, &event.plan_stamp))
        {
            self.buffered = Some(event);
            if let Some(pending) = &mut self.pending {
                pending.buffered_during_read = true;
            }
        }
        self.resync()
    }

    fn history(
        &mut self,
        stamp: Option<PlanStamp>,
        plan: Option<Option<PlanSnapshot>>,
        pending: HistoryRequest,
    ) -> PlanEffect {
        if stamp.is_some() && !plan.as_ref().is_some_and(|p| valid_numbers(p.as_ref())) {
            return self.fail();
        }
        if pending.reread {
            return self.resync();
        }
        if matches!(self.subscription, Subscription::Legacy) || stamp.is_none() {
            if matches!(self.subscription, Subscription::Versioned(_)) {
                return self.fail();
            }
            if pending.legacy_changed {
                return PlanEffect::Ignore;
            }
            return plan.map_or(PlanEffect::Ignore, |p| self.replace(p));
        }
        let (Some(mut stamp), Some(mut plan)) = (stamp, plan) else {
            return self.fail();
        };
        if self
            .buffered
            .as_ref()
            .is_some_and(|event| event.plan_stamp.instance_id != stamp.instance_id)
        {
            if pending.buffered_during_read {
                return self.resync();
            }
            self.buffered = None;
        }
        if pending.terminal.as_ref().is_some_and(|t| {
            !covers(&stamp, t)
                && !self.seen(t)
                && !self
                    .buffered
                    .as_ref()
                    .is_some_and(|event| covers(&event.plan_stamp, t))
        }) {
            return self.resync();
        }
        if self.seen(&stamp) {
            if self.retry
                && matches!(&self.subscription, Subscription::Versioned(current) if *current == stamp)
            {
                self.retry = false;
                return PlanEffect::Render;
            }
            return PlanEffect::Ignore;
        }
        if let Some(event) = self
            .buffered
            .take()
            .filter(|event| event.plan_stamp.revision > stamp.revision)
        {
            stamp = event.plan_stamp;
            plan = event.plan;
        }
        self.run = None;
        self.subscription = Subscription::Versioned(stamp);
        self.replace(plan)
    }

    fn replace(&mut self, plan: Option<PlanSnapshot>) -> PlanEffect {
        let plan = plan.filter(PlanSnapshot::has_content);
        let recovered = std::mem::take(&mut self.retry);
        if plan == self.plan {
            return if recovered {
                PlanEffect::Render
            } else {
                PlanEffect::Ignore
            };
        }
        self.rows = plan.as_ref().map(PlanRows::new).unwrap_or_default();
        self.plan = plan;
        PlanEffect::Render
    }
}

fn valid_numbers(plan: Option<&PlanSnapshot>) -> bool {
    let Some(plan) = plan else { return true };
    let mut seen = HashSet::with_capacity(plan.total());
    plan.items
        .iter()
        .all(|item| item.number.is_some_and(|n| seen.insert(n)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aleph_protocol::plan::PlanItem;
    use PlanItemStatus::{Completed, InProgress, Pending};

    fn plan(numbers: &[u32]) -> PlanSnapshot {
        PlanSnapshot {
            items: numbers
                .iter()
                .map(|&n| PlanItem {
                    text: format!("step {n}"),
                    status: Pending,
                    number: n.try_into().ok(),
                })
                .collect(),
            ..Default::default()
        }
    }

    fn stamp(instance: &str, revision: u64) -> PlanStamp {
        PlanStamp {
            instance_id: instance.into(),
            revision,
        }
    }

    fn change(revision: u64, plan: Option<PlanSnapshot>) -> PlanInput {
        PlanInput::Change(PlanChanged {
            session_key: "a".into(),
            plan_stamp: stamp("core", revision),
            plan,
        })
    }

    fn history(
        request: u64,
        plan_stamp: Option<PlanStamp>,
        plan: Option<PlanSnapshot>,
    ) -> PlanInput {
        PlanInput::History {
            request,
            session_key: "a".into(),
            plan_stamp,
            plan: Some(plan),
        }
    }

    fn start(view: &mut PlanView, generation: u64) -> u64 {
        view.reset("a".into(), generation);
        assert_eq!(
            view.apply(generation, PlanInput::Subscribed),
            PlanEffect::Resync
        );
        view.pending_request().unwrap()
    }

    #[test]
    fn late_history_after_aba() {
        let mut view = PlanView::default();
        let old = 1;
        let first = start(&mut view, old);
        let reply = history(first, Some(stamp("core", 9)), None);
        view.reset("b".into(), 2);
        let latest = start(&mut view, 3);
        view.apply(3, history(latest, Some(stamp("core", 1)), Some(plan(&[1]))));
        assert_eq!(view.apply(old, reply), PlanEffect::Ignore);
        assert_eq!(view.apply(old, change(10, None)), PlanEffect::Ignore);
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
    }

    fn terminal(plan_stamp: Option<PlanStamp>) -> PlanInput {
        PlanInput::Terminal {
            run_id: "run".into(),
            plan_stamp,
            plan: Some(plan(&[99])),
        }
    }

    fn receipt(run: &str, completion_seq: Option<u64>, n: u32) -> PlanInput {
        PlanInput::Legacy {
            run_id: run.into(),
            completion_seq,
            plan: plan(&[n]),
        }
    }

    #[test]
    fn reconcile() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        assert_eq!(view.apply(1, change(12, Some(plan(&[5])))), Ignore);
        assert_eq!(view.apply(1, change(10, None)), Ignore);
        let foreign = PlanChanged {
            session_key: "b".into(),
            plan_stamp: stamp("core", 15),
            plan: None,
        };
        assert_eq!(view.apply(1, PlanInput::Change(foreign)), Ignore);
        assert_eq!(view.snapshot(), None);
        assert_eq!(
            view.apply(1, history(request, Some(stamp("core", 9)), None)),
            Render
        );
        assert_eq!(view.snapshot(), Some(&plan(&[5])));
        assert_eq!(view.apply(1, change(12, None)), Ignore);
        assert_eq!(view.apply(1, change(11, None)), Ignore);
        assert_eq!(view.apply(1, change(20, Some(plan(&[8])))), Render);
        assert_eq!(view.apply(1, terminal(Some(stamp("core", 19)))), Ignore);
        assert_eq!(view.apply(1, terminal(Some(stamp("core", 20)))), Ignore);
        assert_eq!(view.apply(1, receipt("run", Some(1), 13)), Ignore);
        let resync_requests = [
            terminal(None),
            terminal(Some(stamp("core", 21))),
            PlanInput::Lost,
        ]
        .into_iter()
        .filter_map(|input| (view.apply(1, input) == Resync).then_some(()))
        .count();
        assert_eq!(resync_requests, 1);
        let refresh = view.pending_request().unwrap();
        assert_eq!(view.apply(1, change(22, Some(plan(&[9])))), Render);
        assert_eq!(
            view.apply(1, history(refresh, Some(stamp("core", 21)), None)),
            Resync
        );
        let correction = view.pending_request().unwrap();
        assert_eq!(
            view.apply(
                1,
                history(correction, Some(stamp("core", 22)), Some(plan(&[9])))
            ),
            Ignore
        );
        assert_eq!(view.pending_request(), None);
        assert_eq!(view.snapshot(), Some(&plan(&[9])));
        assert_eq!(view.apply(1, change(23, None)), Render);
        assert_eq!(view.snapshot(), None);
        assert_eq!(view.rows().total(), 0);
    }

    #[test]
    fn loss_during_history_coalesces_into_one_follow_up() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        for _ in 0..3 {
            assert_eq!(view.apply(1, PlanInput::Lost), Ignore);
            assert_eq!(view.pending_request(), Some(request));
        }
        let stale = || history(request, Some(stamp("core", 5)), Some(plan(&[5])));
        assert_eq!(view.apply(1, stale()), Resync);
        let next = view.pending_request().unwrap();
        assert_ne!(request, next);
        assert_eq!(view.apply(1, stale()), Ignore);
        assert_eq!(
            view.apply(1, history(next, Some(stamp("core", 6)), Some(plan(&[6])))),
            Render
        );
        assert_eq!(view.snapshot(), Some(&plan(&[6])));
        assert_eq!(view.pending_request(), None);
    }

    #[test]
    fn uncertain_terminal_during_history_requires_a_later_read() {
        use PlanEffect::*;
        for final_stamp in [None, Some(stamp("new", 1))] {
            let mut view = PlanView::default();
            let first = start(&mut view, 1);
            view.apply(1, history(first, Some(stamp("core", 5)), Some(plan(&[5]))));
            assert_eq!(view.apply(1, PlanInput::Lost), Resync);
            let request = view.pending_request().unwrap();
            assert_eq!(view.apply(1, terminal(final_stamp)), Ignore);
            assert_eq!(
                view.apply(1, history(request, Some(stamp("core", 5)), None)),
                Resync
            );
            assert_eq!(view.snapshot(), Some(&plan(&[5])));
            let next = view.pending_request().unwrap();
            assert_eq!(
                view.apply(1, history(next, Some(stamp("new", 1)), None)),
                Render
            );
            assert_eq!(view.snapshot(), None);
            assert_eq!(view.pending_request(), None);
        }
    }

    #[test]
    fn restart_during_history_preserves_the_event_until_a_new_baseline() {
        use PlanEffect::*;
        for known in [false, true] {
            let mut view = PlanView::default();
            let first = start(&mut view, 1);
            if known {
                view.apply(1, history(first, Some(stamp("old", 5)), Some(plan(&[5]))));
                assert_eq!(view.apply(1, PlanInput::Lost), Resync);
            }
            let request = view.pending_request().unwrap();
            assert_eq!(view.apply(1, change(2, Some(plan(&[2])))), Ignore);
            assert_eq!(
                view.apply(1, history(request, Some(stamp("old", 5)), Some(plan(&[5])))),
                Resync
            );
            assert_eq!(view.snapshot(), known.then(|| plan(&[5])).as_ref());
            let next = view.pending_request().unwrap();
            assert_eq!(
                view.apply(1, history(next, Some(stamp("core", 1)), None)),
                Render
            );
            assert_eq!(view.snapshot(), Some(&plan(&[2])));
            assert_eq!(view.pending_request(), None);
        }
    }

    #[test]
    fn fresh_history_can_supersede_a_buffer_from_another_instance() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        let first = start(&mut view, 1);
        assert_eq!(view.apply(1, change(7, Some(plan(&[7])))), Ignore);
        assert_eq!(
            view.apply(1, history(first, Some(stamp("old", 1)), None)),
            Resync
        );
        let next = view.pending_request().unwrap();
        assert_eq!(
            view.apply(1, history(next, Some(stamp("latest", 1)), Some(plan(&[1])))),
            Render
        );
        assert_eq!(view.pending_request(), None);
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
    }

    #[test]
    fn missing_terminal_stamp_during_initial_history_requires_correction() {
        let mut view = PlanView::default();
        let first = start(&mut view, 1);
        view.apply(1, PlanInput::RunStarted("run".into()));
        view.apply(1, terminal(None));
        assert_eq!(
            view.apply(1, history(first, Some(stamp("core", 5)), None)),
            PlanEffect::Resync
        );
        assert_eq!(view.snapshot(), Some(&plan(&[99])));
    }

    #[test]
    fn subscription_failure_still_rejects_malformed_stamped_history() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        view.reset("a".into(), 1);
        assert_eq!(view.apply(1, PlanInput::SubscriptionFailed), Resync);
        let first = view.pending_request().unwrap();
        assert_eq!(
            view.apply(1, history(first, None, Some(plan(&[0])))),
            Render
        );
        for numbers in [[2, 2], [1, 0]] {
            assert_eq!(view.apply(1, PlanInput::Lost), Resync);
            let request = view.pending_request().unwrap();
            assert_eq!(
                view.apply(
                    1,
                    history(request, Some(stamp("core", 6)), Some(plan(&numbers)))
                ),
                Retry
            );
            assert_eq!(view.snapshot(), Some(&plan(&[0])));
        }
    }

    #[test]
    fn restart_requires_authorized_history_before_comparing_revisions() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(
            1,
            history(request, Some(stamp("old", 100)), Some(plan(&[1]))),
        );
        assert_eq!(
            view.apply(1, change(2, Some(plan(&[2])))),
            PlanEffect::Resync
        );
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        let request = view.pending_request().unwrap();
        view.apply(1, history(request, Some(stamp("core", 1)), None));
        assert_eq!(view.snapshot(), Some(&plan(&[2])));
        assert_eq!(
            view.apply(1, terminal(Some(stamp("core", 3)))),
            PlanEffect::Resync
        );
    }

    #[test]
    fn failed_request_and_late_reply_cannot_erase_the_plan() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        let first = start(&mut view, 1);
        view.apply(1, history(first, Some(stamp("core", 1)), Some(plan(&[1]))));
        assert_eq!(view.apply(1, PlanInput::Lost), Resync);
        let failed = view.pending_request().unwrap();
        assert_eq!(view.apply(1, PlanInput::Failed { request: failed }), Retry);
        assert!(view.needs_retry());
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        assert_eq!(view.apply(1, PlanInput::Lost), Resync);
        let latest = view.pending_request().unwrap();
        assert_ne!(failed, latest);
        assert_eq!(
            view.apply(1, history(failed, Some(stamp("old", 99)), None)),
            Ignore
        );
        assert_eq!(view.apply(1, PlanInput::Failed { request: failed }), Ignore);
        assert_eq!(
            view.apply(1, history(latest, Some(stamp("core", 2)), Some(plan(&[2])))),
            Render
        );
        assert!(!view.needs_retry());
        let request = start(&mut view, 2);
        assert_eq!(view.snapshot(), Some(&plan(&[2])));
        assert_eq!(view.apply(2, PlanInput::Deleted), Render);
        assert_eq!(view.snapshot(), None);
        assert_eq!(view.pending_request(), None);
        assert_eq!(
            view.apply(
                2,
                history(request, Some(stamp("core", 3)), Some(plan(&[3])))
            ),
            Ignore
        );
        assert_eq!(view.apply(2, PlanInput::Subscribed), Ignore);
    }

    #[test]
    fn legacy_completion_order_is_scoped_to_the_admitted_run() {
        use PlanEffect::*;
        let mut view = PlanView::default();
        view.reset("a".into(), 1);
        assert_eq!(view.apply(1, PlanInput::SubscriptionFailed), Resync);
        let request = view.pending_request().unwrap();
        view.apply(
            1,
            history(request, Some(stamp("core", 4)), Some(plan(&[1]))),
        );
        assert_eq!(view.apply(1, change(9, None)), Ignore);
        view.apply(1, PlanInput::RunStarted("first".into()));
        assert_eq!(view.apply(1, receipt("first", Some(8), 2)), Render);
        assert_eq!(view.apply(1, receipt("first", Some(7), 3)), Ignore);
        assert_eq!(view.apply(1, receipt("first", Some(8), 4)), Ignore);
        assert_eq!(view.apply(1, receipt("first", None, 5)), Ignore);
        assert_eq!(view.snapshot(), Some(&plan(&[2])));
        view.apply(1, PlanInput::RunStarted("run".into()));
        assert_eq!(view.apply(1, receipt("run", None, 6)), Render);
        assert_eq!(view.apply(1, receipt("run", Some(1), 7)), Render);
        assert_eq!(view.apply(1, receipt("first", Some(10), 8)), Ignore);
        assert_eq!(view.apply(1, terminal(None)), Render);
        assert_eq!(view.snapshot(), Some(&plan(&[99])));
        assert_eq!(view.apply(1, receipt("run", Some(2), 9)), Ignore);
    }

    #[test]
    fn unstamped_history_never_overwrites_a_later_receipt_or_a_versioned_plan() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(1, PlanInput::RunStarted("run".into()));
        view.apply(1, receipt("run", Some(1), 2));
        view.apply(1, history(request, None, None));
        assert_eq!(view.snapshot(), Some(&plan(&[2])));
        view.apply(1, PlanInput::Lost);
        let request = view.pending_request().unwrap();
        view.apply(
            1,
            history(request, Some(stamp("core", 5)), Some(plan(&[3]))),
        );
        view.apply(1, PlanInput::Lost);
        let request = view.pending_request().unwrap();
        assert_eq!(
            view.apply(1, history(request, None, None)),
            PlanEffect::Retry
        );
        view.apply(1, receipt("run", Some(2), 4));
        assert_eq!(view.snapshot(), Some(&plan(&[3])));
    }

    #[test]
    fn omitted_history_is_not_an_explicit_clear() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(1, history(request, None, Some(plan(&[0, 0]))));
        assert!(view.rows().visible(false).is_empty());
        for versioned in [false, true] {
            view.apply(1, PlanInput::Lost);
            let request = view.pending_request().unwrap();
            let effect = view.apply(
                1,
                PlanInput::History {
                    request,
                    session_key: "a".into(),
                    plan_stamp: versioned.then(|| stamp("core", 2)),
                    plan: None,
                },
            );
            assert_eq!(
                effect,
                if versioned {
                    PlanEffect::Retry
                } else {
                    PlanEffect::Ignore
                }
            );
            assert_eq!(view.snapshot(), Some(&plan(&[0, 0])));
        }
        view.apply(1, PlanInput::Lost);
        let request = view.pending_request().unwrap();
        view.apply(1, history(request, None, None));
        assert_eq!(view.snapshot(), None);
    }

    #[test]
    fn disconnect_drops_pending_messages_but_preserves_visible_content() {
        let mut view = PlanView::default();
        let first = start(&mut view, 1);
        view.apply(1, history(first, Some(stamp("core", 1)), Some(plan(&[1]))));
        assert_eq!(view.apply(1, PlanInput::Disconnected), PlanEffect::Retry);
        assert_eq!(view.apply(1, change(4, None)), PlanEffect::Ignore);
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        view.reset("a".into(), 2);
        view.apply(2, change(5, Some(plan(&[5]))));
        assert_eq!(view.apply(2, PlanInput::Subscribed), PlanEffect::Resync);
        let request = view.pending_request().unwrap();
        view.apply(2, history(request, Some(stamp("core", 2)), None));
        assert_eq!(view.snapshot(), Some(&plan(&[5])));
        view.reset("b".into(), 3);
        assert_eq!(view.snapshot(), None);
        assert_eq!(view.rows().total(), 0);
    }

    #[test]
    fn successful_retry_at_the_same_revision_clears_the_warning() {
        let mut view = PlanView::default();
        let first = start(&mut view, 1);
        view.apply(1, history(first, Some(stamp("core", 5)), Some(plan(&[1]))));
        view.apply(1, PlanInput::Lost);
        let request = view.pending_request().unwrap();
        view.apply(1, PlanInput::Failed { request });
        assert!(view.needs_retry());
        view.apply(1, PlanInput::Lost);
        let retry = view.pending_request().unwrap();
        assert_eq!(
            view.apply(1, history(retry, Some(stamp("core", 5)), Some(plan(&[1])))),
            PlanEffect::Render
        );
        assert!(!view.needs_retry());
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
    }

    #[test]
    fn subscription_retry_invalidates_the_legacy_history_request() {
        let mut view = PlanView::default();
        view.reset("a".into(), 1);
        view.apply(1, PlanInput::SubscriptionFailed);
        let old = view.pending_request().unwrap();
        assert!(view.needs_retry());
        assert_eq!(view.apply(1, PlanInput::Subscribed), PlanEffect::Resync);
        let latest = view.pending_request().unwrap();
        assert_ne!(old, latest);
        assert_eq!(
            view.apply(1, history(old, Some(stamp("core", 4)), None)),
            PlanEffect::Ignore
        );
        view.apply(1, history(latest, Some(stamp("core", 3)), Some(plan(&[1]))));
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        assert!(!view.needs_retry());
    }

    #[test]
    fn terminal_ahead_of_pending_history_still_requires_correction() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(
            1,
            history(request, Some(stamp("core", 1)), Some(plan(&[1]))),
        );
        assert_eq!(view.apply(1, PlanInput::Lost), PlanEffect::Resync);
        let request = view.pending_request().unwrap();
        assert_eq!(
            view.apply(1, terminal(Some(stamp("core", 3)))),
            PlanEffect::Ignore
        );
        assert_eq!(
            view.apply(1, history(request, Some(stamp("core", 2)), None)),
            PlanEffect::Resync
        );
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        let request = view.pending_request().unwrap();
        view.apply(
            1,
            history(request, Some(stamp("core", 3)), Some(plan(&[3]))),
        );
        assert_eq!(view.snapshot(), Some(&plan(&[3])));
        assert_eq!(view.pending_request(), None);
    }

    #[test]
    fn terminal_during_first_history_does_not_allow_an_older_baseline() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(1, PlanInput::RunStarted("run".into()));
        view.apply(1, terminal(Some(stamp("core", 3))));
        assert_eq!(
            view.apply(1, history(request, Some(stamp("core", 2)), None)),
            PlanEffect::Resync
        );
        let retry = view.pending_request().unwrap();
        view.apply(1, history(retry, Some(stamp("core", 3)), Some(plan(&[3]))));
        assert_eq!(view.snapshot(), Some(&plan(&[3])));
    }

    #[test]
    fn buffered_update_can_already_cover_the_terminal() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(1, PlanInput::RunStarted("run".into()));
        view.apply(1, change(4, Some(plan(&[4]))));
        view.apply(1, terminal(Some(stamp("core", 3))));
        assert_eq!(
            view.apply(1, history(request, Some(stamp("core", 2)), None)),
            PlanEffect::Render
        );
        assert_eq!(view.pending_request(), None);
        assert_eq!(view.snapshot(), Some(&plan(&[4])));
    }

    #[test]
    fn legacy_empty_terminal_clears_but_an_objective_alone_is_visible() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        let objective = PlanSnapshot {
            objective: Some("ship".into()),
            ..Default::default()
        };
        view.apply(1, history(request, None, Some(objective.clone())));
        assert_eq!(view.snapshot(), Some(&objective));
        assert_eq!(view.rows().total(), 0);
        view.apply(1, PlanInput::RunStarted("run".into()));
        view.apply(
            1,
            PlanInput::Terminal {
                run_id: "run".into(),
                plan_stamp: None,
                plan: Some(PlanSnapshot::default()),
            },
        );
        assert_eq!(view.snapshot(), None);
    }

    #[test]
    fn malformed_updates_preserve_the_last_valid_snapshot() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(
            1,
            history(request, Some(stamp("core", 1)), Some(plan(&[1]))),
        );
        for numbers in [[2, 2], [1, 0]] {
            assert_eq!(
                view.apply(1, change(3, Some(plan(&numbers)))),
                PlanEffect::Retry
            );
            assert_eq!(view.snapshot(), Some(&plan(&[1])));
        }
        view.apply(1, PlanInput::Lost);
        let request = view.pending_request().unwrap();
        assert_eq!(
            view.apply(
                1,
                history(request, Some(stamp("core", 4)), Some(plan(&[5, 5])))
            ),
            PlanEffect::Retry
        );
        assert_eq!(view.snapshot(), Some(&plan(&[1])));
        assert_eq!(view.apply(1, change(2, None)), PlanEffect::Render);
    }

    #[test]
    fn last_active() {
        let mut p = plan(&[1, 2, 3, 4, 5, 6]);
        p.items[5].status = InProgress;
        let rows = PlanRows::new(&p);
        assert_eq!(rows.visible(false), &[5]);
        assert_eq!(rows.visible(true), &[0, 1, 2, 3, 4, 5]);
        p.items[0].status = InProgress;
        p.items.reverse();
        let rows = PlanRows::new(&p);
        assert_eq!(rows.visible(false), &[5]);
        assert_eq!(rows.visible(true), &[5, 4, 3, 2, 1, 0]);
    }

    #[test]
    fn append_while_running() {
        let mut p = plan(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(PlanRows::new(&p).visible(true), &[0, 1, 2, 3, 4, 5]);
        p.items[0].status = Completed;
        p.items[1].status = InProgress;
        p.items.extend(plan(&[7]).items);
        let rows = PlanRows::new(&p);
        let display_numbers: Vec<_> = rows.visible(true).iter().map(|&i| rows.number(i)).collect();
        assert_eq!(display_numbers, [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(rows.visible(false), &[1]);
        assert_eq!(rows.done_count(), 1);
        assert_eq!(rows.total(), 7);
        for item in &mut p.items {
            item.status = Completed;
        }
        assert!(PlanRows::new(&p).visible(false).is_empty());
    }

    #[test]
    fn source_positions_are_the_fallback_for_legacy_items() {
        for n in 0..=5 {
            let rows = PlanRows::new(&plan(&vec![0; n]));
            assert!(rows.visible(false).is_empty());
            assert_eq!(rows.visible(true), (0..n).collect::<Vec<_>>());
            assert_eq!(rows.total(), n);
        }
        let mut p = plan(&[0, 0, 0]);
        p.items[0].status = Completed;
        let rows = PlanRows::new(&p);
        assert_eq!(rows.visible(true), &[0, 1, 2]);
        assert_eq!(rows.number(0), 1);
        assert_eq!(rows.number(2), 3);
    }

    #[test]
    fn replacement_rebuilds_source_indices_in_number_order() {
        let mut view = PlanView::default();
        let request = start(&mut view, 1);
        view.apply(
            1,
            history(request, Some(stamp("core", 1)), Some(plan(&[1, 2, 3]))),
        );
        view.apply(1, change(2, Some(plan(&[7, 3, 1]))));
        assert_eq!(view.rows().visible(true), &[2, 1, 0]);
        assert_eq!(view.rows().number(0), 7);
        assert_eq!(view.snapshot(), Some(&plan(&[7, 3, 1])));
    }
}
