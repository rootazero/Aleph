//! Versioned, model-directed collaboration on the Tasks scheduler.
mod budget;
mod coordinator;
pub fn help() -> String {
    let b = Budget::default();
    format!(
        "/swarm \"<goal>\" [--team <id>] · 最多 {} 轮决策，累计 {} 次派发（含重试）\n/swarm --control <run_id> status|approve <digest>|decline <digest>|increase <rounds> <dispatches>|finish|cancel [--team <id>]",
        b.rounds, b.dispatches
    )
}
pub mod capability;
mod proposal;
pub use budget::Budget;
pub use proposal::{Change, Outcome, Proposal, Snapshot};
#[cfg(test)]
mod tests;
