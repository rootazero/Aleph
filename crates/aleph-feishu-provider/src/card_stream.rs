use crate::{
    rest::{Mutation, Rest},
    runtime::StateData,
};
use aleph_feishu_provider_ipc::{
    BoundReplyTargetWire, StreamCleanupOutcomeWire as Cleanup, StreamId, StreamSettlementWire,
    StreamTextOutcomeWire as Text,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    sync::{oneshot, Notify},
    task::JoinSet,
    time::{sleep_until, timeout_at, Instant},
};

const MAX_STREAMS: usize = 16;
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(100);

pub struct CardStreams {
    state: Arc<StateData>,
    registry: Mutex<Registry>,
}

#[derive(Default)]
struct Registry {
    closed: bool,
    cleanup_failed: bool,
    active: HashMap<StreamId, Arc<Mailbox>>,
    workers: JoinSet<Cleanup>,
}

#[derive(Debug)]
pub enum StreamError {
    Busy,
    Invalid,
}

pub const STALE: StreamSettlementWire = StreamSettlementWire {
    text: Text::Stale,
    cleanup: Cleanup::Stale,
};

pub struct Settlement {
    text: oneshot::Receiver<Text>,
    cleanup: oneshot::Receiver<Cleanup>,
}

impl Settlement {
    pub async fn outcome(self) -> StreamSettlementWire {
        StreamSettlementWire {
            text: self.text.await.unwrap_or(Text::UnknownOutcome),
            cleanup: self.cleanup.await.unwrap_or(Cleanup::Failed),
        }
    }
}

struct SettlementReply {
    text: oneshot::Sender<Text>,
    cleanup: oneshot::Sender<Cleanup>,
}

impl CardStreams {
    pub fn new(state: Arc<StateData>) -> Self {
        Self {
            state,
            registry: Mutex::new(Registry::default()),
        }
    }

    // Core assigns a fresh opaque ID for each open. Each registry belongs to
    // one verified duplex binding and is discarded with that connection.
    pub async fn open(
        &self,
        id: StreamId,
        target: BoundReplyTargetWire,
    ) -> Result<StreamId, StreamError> {
        let mut registry = self.registry.lock().unwrap();
        while let Some(result) = registry.workers.try_join_next() {
            registry.cleanup_failed |= failed(result);
        }
        if registry.closed
            || id.0.is_empty()
            || id.0.len() > 128
            || !Rest::valid_stream_target(&target)
            || registry.active.contains_key(&id)
        {
            return Err(StreamError::Invalid);
        }
        if registry.workers.len() >= MAX_STREAMS {
            return Err(StreamError::Busy);
        }
        let mailbox = Arc::new(Mailbox::default());
        registry
            .workers
            .spawn(run_stream(self.state.clone(), target, mailbox.clone()));
        registry.active.insert(id.clone(), mailbox);
        Ok(id)
    }

    // Acknowledgment confirms acceptance of the absolute value into the mailbox.
    pub async fn snapshot(&self, id: StreamId, text: String) -> Result<(), StreamError> {
        let registry = self.registry.lock().unwrap();
        let mailbox = registry.active.get(&id).ok_or(StreamError::Invalid)?;
        mailbox.put(Work::Snapshot(text));
        Ok(())
    }

    // Admission and consumption happen in IPC receive order. Only the returned
    // receiver waits on platform I/O.
    pub fn settle(&self, id: StreamId, final_text: String) -> Option<Settlement> {
        let mut registry = self.registry.lock().unwrap();
        let mailbox = registry.active.remove(&id)?;
        let (send_text, text) = oneshot::channel();
        let (send_cleanup, cleanup) = oneshot::channel();
        mailbox.put(Work::Settle(
            final_text,
            SettlementReply {
                text: send_text,
                cleanup: send_cleanup,
            },
        ));
        Some(Settlement { text, cleanup })
    }

    pub async fn shutdown(&self, deadline: Instant) -> bool {
        let (mut workers, mut cleanup_failed) = {
            let mut registry = self.registry.lock().unwrap();
            registry.closed = true;
            for (_, mailbox) in registry.active.drain() {
                mailbox.put(Work::Close);
            }
            (
                std::mem::take(&mut registry.workers),
                registry.cleanup_failed,
            )
        };
        while !workers.is_empty() {
            match timeout_at(deadline, workers.join_next()).await {
                Ok(Some(result)) => cleanup_failed |= failed(result),
                Ok(None) => break,
                Err(_) => {
                    workers.abort_all();
                    return false;
                }
            }
        }
        !cleanup_failed
    }
}

fn failed(result: Result<Cleanup, tokio::task::JoinError>) -> bool {
    !matches!(result, Ok(Cleanup::Complete | Cleanup::NotRequired))
}

#[derive(Default)]
struct Mailbox {
    pending: Mutex<Option<Work>>,
    changed: Notify,
}

enum Work {
    Snapshot(String),
    Settle(String, SettlementReply),
    Close,
}

impl Mailbox {
    fn put(&self, work: Work) {
        *self.pending.lock().unwrap() = Some(work);
        self.changed.notify_one();
    }

    fn restore_snapshot(&self, text: String) {
        let mut pending = self.pending.lock().unwrap();
        if pending.is_none() {
            *pending = Some(Work::Snapshot(text));
        }
    }

    async fn next(&self, next_update: Instant) -> Work {
        loop {
            let throttle = {
                let mut pending = self.pending.lock().unwrap();
                match pending.as_ref() {
                    None => false,
                    Some(Work::Snapshot(_)) if Instant::now() < next_update => true,
                    Some(_) => return pending.take().unwrap(),
                }
            };
            if throttle {
                tokio::select! {
                    _ = sleep_until(next_update) => {},
                    _ = self.changed.notified() => {},
                }
            } else {
                self.changed.notified().await;
            }
        }
    }
}

async fn run_stream(
    state: Arc<StateData>,
    target: BoundReplyTargetWire,
    mailbox: Arc<Mailbox>,
) -> Cleanup {
    let mut next_update = Instant::now();
    let mut stream = Writer::new(&state, &target);
    loop {
        match mailbox.next(next_update).await {
            Work::Snapshot(text) => {
                match stream.card {
                    Card::Idle if !text.is_empty() => {
                        stream.start().await;
                        mailbox.restore_snapshot(text);
                    }
                    Card::Published => {
                        if stream.update(&text).await == Mutation::Confirmed(()) {
                            stream.summary = summary(&text);
                        }
                    }
                    _ => continue,
                }
                next_update = Instant::now() + SNAPSHOT_INTERVAL;
            }
            Work::Settle(text, reply) => {
                if !text.is_empty() && matches!(stream.card, Card::Idle) {
                    stream.start().await;
                }
                let _ = reply.text.send(stream.final_text(&text).await);
                let cleanup = stream.cleanup().await;
                let _ = reply.cleanup.send(cleanup);
                return cleanup;
            }
            Work::Close => return stream.cleanup().await,
        }
    }
}

enum Card {
    Idle,
    Absent,
    Published,
    Unknown,
}

struct Writer<'a> {
    state: &'a StateData,
    target: &'a BoundReplyTargetWire,
    card: Card,
    card_id: Option<String>,
    typing: Option<(&'a str, String)>,
    orphaned: bool,
    seq: u64,
    summary: String,
}

impl<'a> Writer<'a> {
    fn new(state: &'a StateData, target: &'a BoundReplyTargetWire) -> Self {
        Self {
            state,
            target,
            card: Card::Idle,
            card_id: None,
            typing: None,
            orphaned: false,
            seq: 0,
            summary: String::new(),
        }
    }

    async fn start(&mut self) {
        let rest = &self.state.rest;
        let config = &self.state.config;
        if config.typing_indicator {
            if let Some(message) = self
                .target
                .inbound_message_id
                .as_deref()
                .or(self.target.reply_to.as_deref())
            {
                match rest.add_typing(config, message).await {
                    Mutation::Confirmed(reaction) => self.typing = Some((message, reaction)),
                    Mutation::Unknown => self.orphaned = true,
                    Mutation::Rejected => {}
                }
            }
        }
        if !config.streaming {
            self.card = Card::Absent;
            return;
        }
        match rest.create_card(config).await {
            Mutation::Confirmed(card) => {
                self.card = match rest.publish_card(config, self.target, &card).await {
                    Mutation::Confirmed(()) => Card::Published,
                    Mutation::Rejected => Card::Absent,
                    Mutation::Unknown => Card::Unknown,
                };
                self.card_id = Some(card);
            }
            Mutation::Rejected => self.card = Card::Absent,
            Mutation::Unknown => {
                self.card = Card::Unknown;
                self.orphaned = true;
            }
        }
    }

    async fn update(&mut self, text: &str) -> Mutation {
        self.seq += 1;
        self.state
            .rest
            .update_card(
                &self.state.config,
                self.card_id.as_deref().unwrap(),
                text,
                self.seq,
            )
            .await
    }

    async fn final_text(&mut self, text: &str) -> Text {
        match self.card {
            Card::Idle | Card::Absent => Text::CardAbsent,
            Card::Unknown => Text::UnknownOutcome,
            Card::Published => match self.update(text).await {
                Mutation::Confirmed(()) => {
                    self.summary = summary(text);
                    Text::CardConfirmed
                }
                Mutation::Rejected => Text::CardIncomplete,
                Mutation::Unknown => Text::UnknownOutcome,
            },
        }
    }

    async fn cleanup(self) -> Cleanup {
        let rest = &self.state.rest;
        let config = &self.state.config;
        let close = async {
            match self.card_id.as_deref() {
                Some(card) => Some(
                    rest.close_card(config, card, &self.summary, self.seq + 1)
                        .await,
                ),
                None => None,
            }
        };
        let remove = async {
            match self.typing {
                Some((message, reaction)) => {
                    Some(rest.remove_typing(config, message, &reaction).await)
                }
                None => None,
            }
        };
        let (card, typing) = tokio::join!(close, remove);
        if self.orphaned
            || card
                .as_ref()
                .is_some_and(|result| *result != Mutation::Confirmed(()))
            || typing
                .as_ref()
                .is_some_and(|result| *result != Mutation::Confirmed(()))
        {
            Cleanup::Failed
        } else if card.is_some() || typing.is_some() {
            Cleanup::Complete
        } else {
            Cleanup::NotRequired
        }
    }
}

fn summary(text: &str) -> String {
    text.chars().take(50).collect()
}
