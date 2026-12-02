use std::collections::HashMap;
use std::io;

use aleph_protocol::subagents_provider::CallId;
use tokio::sync::oneshot;

const MAX_PENDING: usize = 128;

/// Correlation for one direction of an established connection. The dispatch
/// owner drops this table on pipe exit to settle every outstanding receiver.
pub struct PendingCalls<T> {
    next: u64,
    calls: HashMap<CallId, oneshot::Sender<T>>,
}

impl<T> Default for PendingCalls<T> {
    fn default() -> Self {
        Self {
            next: 1,
            calls: HashMap::new(),
        }
    }
}

impl<T> PendingCalls<T> {
    pub fn reserve(&mut self) -> io::Result<(CallId, oneshot::Receiver<T>)> {
        if self.calls.len() >= MAX_PENDING {
            return Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "Subagents pending call limit reached",
            ));
        }
        let id = CallId(self.next);
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Subagents call IDs exhausted"))?;
        let (sender, receiver) = oneshot::channel();
        self.calls.insert(id, sender);
        Ok((id, receiver))
    }

    pub fn contains(&self, id: CallId) -> bool {
        self.calls.contains_key(&id)
    }

    /// A known call can finish after its local receiver has been cancelled.
    pub fn settle(&mut self, id: CallId, result: T) -> bool {
        match self.calls.remove(&id) {
            Some(sender) => {
                let _ = sender.send(result);
                true
            }
            None => false,
        }
    }

    pub fn clear(&mut self) {
        self.calls.clear();
    }

    pub fn len(&self) -> usize {
        self.calls.len()
    }

    pub fn is_empty(&self) -> bool {
        self.calls.is_empty()
    }
}
