use crate::tabs::TabModel;
use futures::future::LocalBoxFuture;
use leptos::prelude::{GetValue, LocalStorage, RwSignal, Signal, StoredValue};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalConnection {
    pub connected: bool,
    pub epoch: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TerminalEvent {
    pub topic: String,
    pub data: Value,
}

/// A single confirmed connection epoch. A failed drain means coverage is
/// uncertain (including local loss), never proof that no events arrived.
/// The consumer owns disposal, including rollback of a partial topic pair.
pub struct TerminalEventStream {
    pub coverage_epoch: u64,
    pub drain: Rc<dyn Fn() -> Result<Vec<TerminalEvent>, String>>,
    pub dispose: Rc<dyn Fn()>,
}

impl TerminalEventStream {
    #[must_use]
    pub fn new(
        coverage_epoch: u64,
        drain: Rc<dyn Fn() -> Result<Vec<TerminalEvent>, String>>,
        dispose: Rc<dyn Fn()>,
    ) -> Self {
        let disposed = Rc::new(Cell::new(false));
        let once = Rc::clone(&disposed);
        let dispose = Rc::new(move || {
            if !once.replace(true) {
                dispose();
            }
        });
        Self {
            coverage_epoch,
            drain,
            dispose,
        }
    }
}

impl Clone for TerminalEventStream {
    fn clone(&self) -> Self {
        Self {
            coverage_epoch: self.coverage_epoch,
            drain: Rc::clone(&self.drain),
            dispose: Rc::clone(&self.dispose),
        }
    }
}

pub type TerminalInvoke =
    Rc<dyn Fn(String, Value) -> LocalBoxFuture<'static, Result<Value, String>>>;
pub type TerminalSubscribe =
    Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<TerminalEventStream, String>>>;

#[derive(Clone)]
pub struct TerminalServices {
    pub invoke: TerminalInvoke,
    pub read_history: TerminalHistoryInvoke,
    pub subscribe: TerminalSubscribe,
    pub connection: Signal<TerminalConnection>,
    pub text: TerminalText,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalText {
    pub new_tab: String,
    pub close_tab: String,
    pub reconnecting: String,
    pub retry: String,
    pub history: HistoryText,
    pub read_refusal: String,
    pub write_refusal: String,
}

pub type TerminalHistoryInvoke = Rc<
    dyn Fn(
        aleph_protocol::pty::PtyHistoryRequest,
        u64,
    ) -> LocalBoxFuture<
        'static,
        Result<aleph_protocol::pty::PtyHistoryResponse, crate::TerminalRpcFailure>,
    >,
>;

#[cfg(test)]
pub(crate) fn test_history() -> TerminalHistoryInvoke {
    use futures::FutureExt;
    Rc::new(|_, _| {
        async { Err(crate::TerminalRpcFailure::local("no history fixture")) }.boxed_local()
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryText {
    pub open: &'static str,
    pub older: &'static str,
    pub live: &'static str,
    pub loading: &'static str,
    pub empty: &'static str,
    pub evicted: &'static str,
    pub unsupported: &'static str,
    pub denied: &'static str,
    pub failed: &'static str,
}

impl HistoryText {
    pub fn for_locale(locale: &str) -> Self {
        if locale == "zh" {
            Self {
                open: "历史输出",
                older: "更早",
                live: "返回实时输出",
                loading: "正在加载历史输出…",
                empty: "暂无历史输出。",
                evicted: "更早的历史输出已清除。",
                unsupported: "当前 Gateway 不支持历史输出。",
                denied: "无权读取历史输出。",
                failed: "无法读取历史输出。",
            }
        } else {
            Self {
                open: "History",
                older: "Older",
                live: "Back to live",
                loading: "Loading history…",
                empty: "No terminal history yet.",
                evicted: "Older terminal history was evicted.",
                unsupported: "This Gateway does not support terminal history.",
                denied: "Permission to read terminal history was denied.",
                failed: "Could not read terminal history.",
            }
        }
    }
}

pub use shared_ui_logic::terminal_mutation::{TerminalMutationCoordinator, TerminalMutationScope};

/// Payload-free invalidation shared only by owners of the same terminal state.
/// Async writes retain this value, not owner-scoped signals or RPC responses.
pub(crate) struct MutationSettlements {
    scope: Rc<dyn TerminalMutationScope>,
    listeners: RefCell<Vec<futures::channel::mpsc::UnboundedSender<()>>>,
}

impl Default for MutationSettlements {
    fn default() -> Self {
        Self::new(Rc::new(TerminalMutationCoordinator::default()))
    }
}

impl MutationSettlements {
    fn new(scope: Rc<dyn TerminalMutationScope>) -> Self {
        Self {
            scope,
            listeners: RefCell::new(Vec::new()),
        }
    }
    pub fn revision(&self) -> u64 {
        self.scope.revision()
    }
    pub fn pending(&self) -> bool {
        self.scope.pending()
    }
    pub fn reserve(&self) -> Option<u64> {
        self.scope.reserve()
    }
    pub fn cancel(&self, ticket: u64) {
        self.scope.cancel(ticket);
        self.wake();
    }
    pub fn settled(&self, ticket: u64) {
        self.scope.settle(ticket);
        self.wake();
    }
    pub(crate) fn wake(&self) {
        self.listeners
            .borrow_mut()
            .retain(|listener| listener.unbounded_send(()).is_ok());
    }

    pub fn listen(&self, wake: futures::channel::mpsc::UnboundedSender<()>) {
        let mut listeners = self.listeners.borrow_mut();
        listeners.retain(|listener| !listener.is_closed());
        listeners.push(wake);
    }
}

/// Selection and payload-free write settlements survive a default-route unmount.
#[derive(Clone, Copy)]
pub struct TerminalSelection {
    tabs: RwSignal<TabModel>,
    settlements: StoredValue<Rc<MutationSettlements>, LocalStorage>,
}

impl Default for TerminalSelection {
    fn default() -> Self {
        Self {
            tabs: RwSignal::new(TabModel::default()),
            settlements: StoredValue::new_local(Rc::new(MutationSettlements::default())),
        }
    }
}

pub fn terminal_state_with_selection(
    services: TerminalServices,
    selection: TerminalSelection,
) -> TerminalState {
    let mut state = terminal_state(services);
    state.tabs = selection.tabs;
    state.settlements = selection.settlements.get_value();
    state
}

#[derive(Clone)]
pub struct TerminalState {
    pub(crate) services: TerminalServices,
    pub(crate) settlements: Rc<MutationSettlements>,
    pub(crate) tabs: RwSignal<TabModel>,
    pub(crate) selection_request: RwSignal<Option<String>>,
    pub(crate) new_request: RwSignal<u64>,
    pub(crate) close_request: RwSignal<Option<String>>,
    pub(crate) actions_disabled: RwSignal<bool>,
}

#[must_use]
pub fn terminal_state(services: TerminalServices) -> TerminalState {
    TerminalState {
        services,
        settlements: Rc::new(MutationSettlements::default()),
        tabs: RwSignal::new(TabModel::default()),
        selection_request: RwSignal::new(None),
        new_request: RwSignal::new(0),
        close_request: RwSignal::new(None),
        actions_disabled: RwSignal::new(true),
    }
}

/// Bind a fresh UI owner to the host's existing authorized terminal scope.
pub fn terminal_state_with_mutations(
    services: TerminalServices,
    scope: Rc<dyn TerminalMutationScope>,
) -> TerminalState {
    let mut state = terminal_state(services);
    state.settlements = Rc::new(MutationSettlements::new(scope));
    state
}
