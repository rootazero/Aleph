use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
pub struct Budget {
    pub rounds: u32,
    pub dispatches: u32,
    pub rounds_used: u32,
    pub dispatches_used: u32,
}
impl Budget {
    pub fn new(rounds: u32, dispatches: u32) -> Self {
        Self {
            rounds,
            dispatches,
            rounds_used: 0,
            dispatches_used: 0,
        }
    }
    pub fn bounded(self, parent: Self) -> Self {
        Self::new(
            self.rounds
                .min(parent.rounds.saturating_sub(parent.rounds_used)),
            self.dispatches
                .min(parent.dispatches.saturating_sub(parent.dispatches_used)),
        )
    }
}
impl Default for Budget {
    fn default() -> Self {
        Self::new(8, 8)
    }
}
