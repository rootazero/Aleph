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

/// A tool phase consumes the matching model phase exactly once.
#[derive(Default)]
pub struct TurnOrder(Phase);

#[derive(Default)]
enum Phase {
    #[default]
    Ready,
    Model(u64),
    Tools,
}

impl TurnOrder {
    pub fn ready(&self) -> bool {
        matches!(self.0, Phase::Ready)
    }
    pub fn model(&mut self, turn: u64) -> bool {
        if !matches!(self.0, Phase::Ready) {
            return false;
        }
        self.0 = Phase::Model(turn);
        true
    }
    pub fn tools(&mut self, turn: u64) -> bool {
        if !matches!(self.0, Phase::Model(id) if id==turn) {
            return false;
        }
        self.0 = Phase::Tools;
        true
    }
}

pub struct TurnContext<'a, S> {
    pub session: &'a S,
    pub iterations: usize,
    pub tool_calls: usize,
    pub cancel: &'a CancellationToken,
}

/// Advanced host adapter. Ordinary consumers only implement Model and Tools.
#[async_trait]
pub trait TurnDriver: Send {
    type Session: Send + Sync;
    type Error: Send;
    fn cancelled(&mut self) -> Self::Error;
    async fn advance(
        &mut self,
        turn: TurnContext<'_, Self::Session>,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>>;
    async fn attach(&mut self, _session: &Self::Session) -> Option<u64> {
        None
    }
    async fn reset_prompt_boundary(&mut self) {}
    async fn stall_elapsed(&mut self) -> Option<Duration> {
        None
    }
    async fn record_activity(&mut self) {}
    async fn tool_errors_in_turn(
        &mut self,
        _session: &Self::Session,
    ) -> Result<usize, Self::Error> {
        Ok(0)
    }
    async fn warn_consecutive_failures(&mut self, _session: &Self::Session) {}
    fn hit_limit(&mut self) -> bool {
        false
    }
    async fn has_unanswered_user_message(&mut self, _session: &Self::Session) -> bool {
        false
    }
    async fn finish_limit(
        &mut self,
        _session: &Self::Session,
        _iterations: usize,
        _reason: Limit,
        _cancel: &CancellationToken,
    ) {
    }
}
