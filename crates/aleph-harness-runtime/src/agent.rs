//! In-memory adapter. Tool hosts own authorization, receipts and recovery.
use super::*;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    sync::atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
pub struct Tool {
    pub name: String,
    pub description: String,
    pub schema: Value,
}

#[derive(Clone, Debug)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug)]
pub enum Failure {
    Rejected(String),
    Retryable(String),
    Denied(String),
    OutcomeUnknown,
    OutputWithheld,
}

#[derive(Debug)]
pub struct Observation {
    pub id: String,
    pub result: Result<Value, Failure>,
}

/// Provider-only state. Excluded from diagnostics and the final transcript.
pub struct Continuation(Value);

impl From<Value> for Continuation {
    fn from(value: Value) -> Self {
        Self(value)
    }
}

impl Continuation {
    pub fn as_value(&self) -> &Value {
        &self.0
    }
}

impl std::fmt::Debug for Continuation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[private]")
    }
}

#[derive(Debug, Default)]
pub struct Reply {
    pub text: String,
    pub calls: Vec<Call>,
    pub images: Vec<String>,
    pub continuation: Option<Continuation>,
    pub tokens: Option<u64>,
}

#[derive(Debug)]
pub enum Message {
    User(String),
    Assistant(Reply),
    Tool(Observation),
}

type Delta<'a> = &'a (dyn Fn(&str) + Send + Sync);

pub struct Request<'a> {
    pub messages: &'a [Message],
    pub tools: &'a [Tool],
    delta: Option<Delta<'a>>,
}

impl Request<'_> {
    pub fn emit(&self, delta: &str) {
        if let Some(send) = self.delta {
            send(delta);
        }
    }
}

#[derive(Debug)]
pub enum Error {
    Cancelled,
    Protocol(&'static str),
    Model(String),
    Transport(String),
}

#[async_trait]
pub trait Model: Send {
    async fn respond(&mut self, request: Request<'_>) -> Result<Reply, Error>;
}

pub struct Batch<'a> {
    pub scope: &'a str,
    pub session: &'a str,
    pub turn: usize,
    pub calls: &'a [Call],
    pub cancel: &'a CancellationToken,
}

#[async_trait]
pub trait Tools: Send {
    /// Discovery only. Authorize each invocation against live host state.
    fn catalog(&self) -> &[Tool];
    /// Settle each call once. Persist uncertain effects before returning or yielding.
    async fn execute(&mut self, batch: Batch<'_>) -> Result<Vec<Observation>, Error>;
}

/// Convenience for ephemeral tools. Use Tools directly for durable receipts.
pub struct Sequential<F> {
    catalog: Vec<Tool>,
    execute: F,
    pending: HashSet<(String, String, String, Value)>,
}

impl<F> Sequential<F> {
    pub fn new(catalog: Vec<Tool>, execute: F) -> Self {
        Self {
            catalog,
            execute,
            pending: HashSet::new(),
        }
    }
}

#[async_trait]
impl<F, Fut> Tools for Sequential<F>
where
    F: FnMut(Call) -> Fut + Send,
    Fut: Future<Output = Observation> + Send,
{
    fn catalog(&self) -> &[Tool] {
        &self.catalog
    }
    async fn execute(&mut self, batch: Batch<'_>) -> Result<Vec<Observation>, Error> {
        let mut output = Vec::with_capacity(batch.calls.len());
        for call in batch.calls {
            if batch.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if !self.catalog.iter().any(|tool| tool.name == call.name) {
                output.push(Observation {
                    id: call.id.clone(),
                    result: Err(Failure::Denied("tool unavailable".into())),
                });
                continue;
            }
            // Reserve before awaiting so dropping this future cannot unlock a retry.
            let key = (
                batch.scope.to_owned(),
                batch.session.to_owned(),
                call.name.clone(),
                call.arguments.clone(),
            );
            if !self.pending.insert(key.clone()) {
                output.push(Observation {
                    id: call.id.clone(),
                    result: Err(Failure::OutcomeUnknown),
                });
                continue;
            }
            let item = (self.execute)(call.clone()).await;
            if item.id != call.id {
                return Err(Error::Protocol("unexpected observation"));
            }
            if !matches!(
                item.result,
                Err(Failure::OutcomeUnknown | Failure::OutputWithheld)
            ) {
                self.pending.remove(&key);
            }
            output.push(item);
        }
        Ok(output)
    }
}

#[derive(Default)]
pub struct Options<'a> {
    pub cancel: CancellationToken,
    pub max_iterations: Option<usize>,
    pub on_delta: Option<Delta<'a>>,
    pub scope: &'a str,
    pub session: Option<String>,
    pub first_turn: usize,
}

#[derive(Debug)]
pub struct Output {
    pub messages: Vec<Message>,
    pub tool_calls: usize,
    pub completion: Completion,
    pub tokens: Option<u64>,
}

struct Memory<'a, M, T> {
    model: &'a mut M,
    tools: &'a mut T,
    messages: Vec<Message>,
    options: Options<'a>,
    tokens: Option<u64>,
}

impl HarnessLoop {
    pub async fn run_agent(
        &self,
        model: &mut impl Model,
        tools: &mut impl Tools,
        input: impl Into<String>,
        mut options: Options<'_>,
    ) -> Result<Output, Error> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let session = options
            .session
            .take()
            .unwrap_or_else(|| format!("local-{}", NEXT.fetch_add(1, Ordering::Relaxed)));
        let cancel = options.cancel.clone();
        let request = HarnessRunRequest {
            session,
            max_iterations: options.max_iterations,
            consecutive_failure_cap: None,
            verifier_veto_cap: usize::MAX,
        };
        let mut memory = Memory {
            model,
            tools,
            messages: vec![Message::User(input.into())],
            options,
            tokens: Some(0),
        };
        let result = self.run(request, &mut memory, &cancel).await?;
        for message in &mut memory.messages {
            if let Message::Assistant(reply) = message {
                reply.continuation = None;
            }
        }
        Ok(Output {
            messages: memory.messages,
            tool_calls: result.tool_calls,
            completion: result.result?,
            tokens: memory.tokens,
        })
    }
}

impl<M: Model, T: Tools> Memory<'_, M, T> {
    async fn step(
        &mut self,
        session: &str,
        index: usize,
        cancel: &CancellationToken,
    ) -> Result<Turn<String>, Error> {
        let turn = self
            .options
            .first_turn
            .checked_add(index)
            .ok_or(Error::Protocol("turn overflow"))?;
        let mut order = TurnOrder::default();
        if !order.model(turn as u64) {
            return Err(Error::Protocol("unexpected model phase"));
        }
        let request = Request {
            messages: &self.messages,
            tools: self.tools.catalog(),
            delta: self.options.on_delta,
        };
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            reply = self.model.respond(request) => reply?,
        };
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        self.tokens = self
            .tokens
            .zip(reply.tokens)
            .and_then(|(a, b)| a.checked_add(b));
        let mut ids = HashSet::new();
        for call in &reply.calls {
            if call.id.trim().is_empty() || !ids.insert(&call.id) {
                return Err(Error::Protocol("empty or duplicate call ID"));
            }
        }
        let executed = reply.calls.len();
        if executed == 0 {
            if reply.text.trim().is_empty() && reply.images.is_empty() {
                return Err(Error::Protocol("empty model response"));
            }
            self.messages.push(Message::Assistant(reply));
            return Ok(Turn::Done);
        }
        if !order.tools(turn as u64) {
            return Err(Error::Protocol("unexpected tools phase"));
        }
        let execution = self.tools.execute(Batch {
            scope: self.options.scope,
            session,
            turn,
            calls: &reply.calls,
            cancel,
        });
        let results = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            result = execution => result?,
        };
        let mut by_id = HashMap::new();
        for item in results {
            if !ids.contains(&item.id) || by_id.insert(item.id.clone(), item).is_some() {
                return Err(Error::Protocol("unknown or duplicate observation"));
            }
        }
        if by_id.len() != executed {
            return Err(Error::Protocol("missing observation"));
        }
        let ordered: Vec<_> = reply
            .calls
            .iter()
            .map(|call| Message::Tool(by_id.remove(&call.id).unwrap()))
            .collect();
        self.messages.push(Message::Assistant(reply));
        self.messages.extend(ordered);
        Ok(Turn::Continue {
            executed,
            vetoed: false,
            split_child: None,
        })
    }
}

#[async_trait]
impl<M: Model, T: Tools> TurnDriver for Memory<'_, M, T> {
    type Session = String;
    type Error = Error;
    async fn advance(
        &mut self,
        ctx: TurnContext<'_, Self::Session>,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>> {
        let TurnContext {
            session,
            iterations,
            cancel,
            ..
        } = ctx;
        self.step(session, iterations, cancel)
            .await
            .map_err(TurnError::Failed)
    }
    fn cancelled(&mut self) -> Error {
        Error::Cancelled
    }
}
