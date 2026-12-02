use std::time::Duration;

use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

pub enum Turn<S> {
    Continue {
        executed: usize,
        vetoed: bool,
        split_child: Option<S>,
    },
    Done,
}

pub enum TurnError<E> {
    TimedOut(Duration),
    Failed(E),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Stall(Duration),
    TurnTimeout(Duration),
    ConsecutiveFailures(usize),
    VerifierVeto(usize),
    Iterations(usize),
}

#[async_trait]
pub trait HarnessPorts: Send {
    type Session: Send + Sync;
    type Error: Send;

    async fn attach(&mut self, session: &Self::Session) -> Option<u64>;
    async fn reset_prompt_boundary(&mut self);
    async fn stall_elapsed(&mut self) -> Option<Duration>;
    async fn record_activity(&mut self);
    fn cancelled(&mut self) -> Self::Error;
    async fn turn(
        &mut self,
        session: &Self::Session,
        iterations: usize,
        tool_calls: usize,
        cancel: &CancellationToken,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>>;
    async fn tool_errors_in_turn(&mut self, session: &Self::Session) -> Result<usize, Self::Error>;
    async fn warn_consecutive_failures(&mut self, session: &Self::Session);
    fn hit_limit(&mut self) -> bool;
    async fn has_unanswered_user_message(&mut self, session: &Self::Session) -> bool;
    async fn finish_limit(
        &mut self,
        session: &Self::Session,
        iterations: usize,
        reason: Limit,
        cancel: &CancellationToken,
    );
}
