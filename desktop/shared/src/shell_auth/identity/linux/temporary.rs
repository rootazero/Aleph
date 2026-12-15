//! Development authorization over authenticated system-bus connections.
use super::{broker::root_bus_owner, system_bus};
use crate::shell_auth::NativeStatus;
use std::{
    collections::HashMap,
    future::poll_fn,
    pin::Pin,
    task::{Context, Waker},
};
use zbus::{
    blocking::{Connection, MessageIterator},
    export::futures_core::Stream,
    message::Type,
    zvariant::Value,
    MatchRule, Message, MessageStream,
};

const LOGIN: &str = "org.freedesktop.login1";
const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY: &str = "org.freedesktop.PolicyKit1.Authority";
const PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const ACTION: &str = "org.aleph.local-install";
const ID: &str = "aleph-local-install";
type Result<T> = std::result::Result<T, NativeStatus>;
fn unavailable<E>(_: E) -> NativeStatus {
    NativeStatus::Unavailable
}

// Reject on any queued session change, lost service owner or disconnected bus.
// Reading the queues never waits for a D-Bus round trip under the Core guard.
pub(crate) struct LoginWatch {
    bus: Connection,
    changes: MessageStream,
    owners: MessageStream,
}
impl LoginWatch {
    pub(crate) fn open() -> Result<Self> {
        let bus = system_bus().map_err(unavailable)?;
        let (login, _) = root_bus_owner(&bus, LOGIN).map_err(unavailable)?;
        let changes = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender(login.as_str())
            .map_err(unavailable)?
            .path_namespace("/org/freedesktop/login1")
            .map_err(unavailable)?
            .build();
        let owners = MatchRule::builder()
            .msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")
            .map_err(unavailable)?
            .member("NameOwnerChanged")
            .map_err(unavailable)?
            .arg(0, LOGIN)
            .map_err(unavailable)?
            .build();
        let changes = MessageIterator::for_match_rule(changes, &bus, None)
            .map_err(unavailable)?
            .into_inner();
        let owners = MessageIterator::for_match_rule(owners, &bus, None)
            .map_err(unavailable)?
            .into_inner();
        if root_bus_owner(&bus, LOGIN).map_err(unavailable)?.0 != login {
            return Err(NativeStatus::Denied);
        }
        Ok(Self {
            bus,
            changes,
            owners,
        })
    }
    pub(crate) fn live(&mut self) -> bool {
        let mut context = Context::from_waker(Waker::noop());
        self.bus.unique_name().is_some()
            && Pin::new(&mut self.changes)
                .poll_next(&mut context)
                .is_pending()
            && Pin::new(&mut self.owners)
                .poll_next(&mut context)
                .is_pending()
    }
}

type Answer = (bool, bool, HashMap<String, String>);
fn decision(granted: bool, challenge: bool, interactive: bool) -> Result<()> {
    if granted == interactive && challenge != interactive {
        Ok(())
    } else {
        Err(NativeStatus::Denied)
    }
}

// One connection per request. The authority resolves the subject from that
// connection, and a cancellation ID is unique within the caller's bus name.
pub(crate) struct Authority {
    bus: Connection,
    owner: String,
}
pub(crate) struct Consent {
    authority: Authority,
    check: Message,
    replies: MessageStream,
}
fn polkit_owner(bus: &Connection) -> Result<String> {
    let dbus = zbus::blocking::Proxy::new(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .map_err(unavailable)?;
    let name: String = dbus.call("GetNameOwner", &(POLKIT,)).map_err(unavailable)?;
    let pid: u32 = dbus
        .call("GetConnectionUnixProcessID", &(&name,))
        .map_err(unavailable)?;
    // Debian runs polkitd under a dedicated unprivileged account.
    let (systemd, init) = root_bus_owner(bus, "org.freedesktop.systemd1").map_err(unavailable)?;
    let unit = zbus::blocking::Proxy::new(
        bus,
        systemd.as_str(),
        "/org/freedesktop/systemd1/unit/polkit_2eservice",
        "org.freedesktop.systemd1.Service",
    )
    .map_err(unavailable)?;
    let main: u32 = unit.get_property("MainPID").map_err(unavailable)?;
    if init != 1 || pid == 0 || main != pid {
        return Err(NativeStatus::Denied);
    }
    Ok(name)
}
impl Authority {
    pub(crate) fn open() -> Result<Self> {
        let bus = system_bus().map_err(unavailable)?;
        let owner = polkit_owner(&bus)?;
        Ok(Self { bus, owner })
    }
    fn subject(&self) -> Result<(&'static str, HashMap<&'static str, Value<'_>>)> {
        let name = self.bus.unique_name().ok_or(NativeStatus::Unavailable)?;
        Ok((
            "system-bus-name",
            HashMap::from([("name", Value::from(name.as_str()))]),
        ))
    }
    pub(crate) fn require_challenge(&self) -> Result<()> {
        tokio::runtime::Handle::current().block_on(self.check_challenge())
    }
    async fn check_challenge(&self) -> Result<()> {
        let body = (
            self.subject()?,
            ACTION,
            HashMap::<&str, &str>::new(),
            0u32,
            "",
        );
        let reply = self
            .bus
            .inner()
            .call_method(
                Some(self.owner.as_str()),
                PATH,
                Some(AUTHORITY),
                "CheckAuthorization",
                &body,
            )
            .await
            .map_err(unavailable)?;
        let (granted, challenge, _): Answer = reply.body().deserialize().map_err(unavailable)?;
        decision(granted, challenge, false)
    }
    pub(crate) fn prepare(self) -> Result<Consent> {
        self.request(true)
    }
    fn request(self, interactive: bool) -> Result<Consent> {
        let body = (
            self.subject()?,
            ACTION,
            HashMap::<&str, &str>::new(),
            u32::from(interactive),
            ID,
        );
        let check = Message::method_call(PATH, "CheckAuthorization")
            .map_err(unavailable)?
            .destination(self.owner.as_str())
            .map_err(unavailable)?
            .interface(AUTHORITY)
            .map_err(unavailable)?
            .build(&body)
            .map_err(unavailable)?;
        let replies = MessageStream::from(self.bus.inner());
        Ok(Consent {
            authority: self,
            check,
            replies,
        })
    }
}
async fn settle_cancelled(
    cancel: impl std::future::Future<Output = Result<()>>,
    answer: impl std::future::Future<Output = Result<()>>,
    budget: std::time::Duration,
    disconnect: impl std::future::Future<Output = Result<()>>,
) -> Result<()> {
    // A cancellation acknowledgement alone does not retire the original prompt.
    match tokio::time::timeout(budget, async { tokio::join!(cancel, answer) }).await {
        // A fast refusal can precede CancelCheckAuthorization and retire its ID.
        Ok((_, Err(NativeStatus::Denied)) | (Ok(()), Ok(()))) => Err(NativeStatus::Denied),
        _ => {
            // Disconnect the unique bus subject before relinquishing isolation.
            disconnect.await?;
            Err(NativeStatus::Unknown)
        }
    }
}

impl Consent {
    pub(crate) fn submit(&self) -> Result<()> {
        self.authority.bus.send(&self.check).map_err(unavailable)
    }
    pub(crate) async fn finish(
        mut self,
        cancelled: impl std::future::Future<Output = ()>,
    ) -> Result<()> {
        let bus = self.authority.bus.inner();
        let owner = self.authority.owner.as_str();
        let answer = async {
            loop {
                let reply = poll_fn(|cx| Pin::new(&mut self.replies).poll_next(cx))
                    .await
                    .ok_or(NativeStatus::Unknown)?
                    .map_err(unavailable)?;
                if reply.header().reply_serial() != Some(self.check.primary_header().serial_num()) {
                    continue;
                }
                if reply.header().sender().map(|s| s.as_str()) != Some(owner) {
                    continue;
                }
                if reply.message_type() != Type::MethodReturn {
                    return Err(NativeStatus::Denied);
                }
                let (granted, challenge, _): Answer =
                    reply.body().deserialize().map_err(unavailable)?;
                decision(granted, challenge, true)?;
                return self.authority.check_challenge().await;
            }
        };
        tokio::pin!(answer);
        tokio::select! {
            biased;
            _ = cancelled => {
                settle_cancelled(async {
                    bus.call_method(Some(owner), PATH, Some(AUTHORITY), "CancelCheckAuthorization", &(ID,)).await.map(|_| ()).map_err(unavailable)
                }, answer, std::time::Duration::from_secs(3), async {
                    bus.clone().close().await.map_err(unavailable)
                }).await
            }
            result = &mut answer => result,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_without_a_terminal_reply_retires_the_caller() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            use std::io::Read;
            use std::time::Duration;
            let (subject, mut peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let result = tokio::time::timeout(
                Duration::from_secs(1),
                settle_cancelled(
                    async { Ok(()) },
                    std::future::pending(),
                    Duration::from_millis(25),
                    async {
                        subject
                            .shutdown(std::net::Shutdown::Both)
                            .map_err(unavailable)
                    },
                ),
            )
            .await
            .expect("cancelled authority never settled");
            assert_eq!(result, Err(NativeStatus::Unknown));
            peer.set_nonblocking(true).unwrap();
            assert_eq!(peer.read(&mut [0]).expect("subject still connected"), 0);
            assert_eq!(
                settle_cancelled(
                    async { Err(NativeStatus::Unavailable) },
                    async { Err(NativeStatus::Denied) },
                    Duration::from_secs(1),
                    async { panic!("definitive refusal") }
                )
                .await,
                Err(NativeStatus::Denied)
            );
            assert_eq!(
                settle_cancelled(
                    async { Err(NativeStatus::Unavailable) },
                    async { Ok(()) },
                    Duration::from_secs(1),
                    async { Ok(()) }
                )
                .await,
                Err(NativeStatus::Unknown)
            );
            assert_eq!(
                settle_cancelled(
                    async { Ok(()) },
                    async { Ok(()) },
                    Duration::from_secs(1),
                    async { panic!("confirmed") }
                )
                .await,
                Err(NativeStatus::Denied)
            );
        });
    }

    #[test]
    fn only_fresh_polkit_challenges_can_precede_or_follow_consent() {
        for granted in [false, true] {
            for challenge in [false, true] {
                assert_eq!(
                    decision(granted, challenge, false).is_ok(),
                    !granted && challenge
                );
                assert_eq!(
                    decision(granted, challenge, true).is_ok(),
                    granted && !challenge
                );
            }
        }
    }

    #[test]
    #[ignore = "Requires the development polkit policy and system bus, never prompts"]
    fn live_noninteractive_response_requires_authentication() {
        let authority = Authority::open().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(authority.check_challenge()).unwrap();
        for cancel in [false, true] {
            let request = Authority::open().unwrap().request(false).unwrap();
            request.submit().unwrap();
            let status = runtime.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    request.finish(async {
                        if !cancel {
                            std::future::pending::<()>().await;
                        }
                    }),
                )
                .await
                .unwrap()
            });
            assert_eq!(status, Err(NativeStatus::Denied), "cancel={cancel}");
        }
        // Without submission there can be no terminal reply or system prompt.
        // Keep a clone alive so dropping Consent cannot accidentally pass this check.
        let unsent = Authority::open().unwrap().request(false).unwrap();
        let subject = unsent.authority.bus.clone();
        assert!(!subject.is_closed());
        let result = runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), unsent.finish(async {}))
                .await
                .expect("private subject never retired")
        });
        assert_eq!(result, Err(NativeStatus::Unknown));
        assert!(subject.is_closed());
        let mut watch = LoginWatch::open().unwrap();
        assert!(watch.live());
        watch.bus.clone().close().unwrap();
        for _ in 0..100 {
            if !watch.live() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("logind watcher survived disconnect");
    }
}
