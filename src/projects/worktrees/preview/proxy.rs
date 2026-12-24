//! A managed origin stays reserved until the provider has retired its page.
use super::{socket_owners, Process};
use std::{io, net::TcpListener, time::Duration};
use tokio::{
    net::TcpStream,
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

#[derive(Clone, Copy)]
struct Upstream {
    port: u16,
    group: u32,
}

impl Upstream {
    fn for_process(process: &Process) -> io::Result<Self> {
        Ok(Self {
            port: process.port,
            group: process
                .child
                .id()
                .ok_or_else(|| io::Error::other("preview exited"))?,
        })
    }

    async fn connect(self) -> io::Result<TcpStream> {
        let stream = TcpStream::connect(("127.0.0.1", self.port)).await?;
        let local = stream.local_addr()?;
        // Only the accepted socket proves who will receive bytes. A listener
        // snapshot or the reverse (Core-side) socket cannot establish this.
        let peer = format!("{}->{local}", stream.peer_addr()?);
        if !socket_owners(self.group, local.port(), "ESTABLISHED", &peer).await {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unverified preview peer",
            ));
        }
        Ok(stream)
    }
}

#[derive(Debug)]
pub(crate) struct Proxy {
    pub(super) port: u16,
    _reservation: TcpListener,
    stop: Option<oneshot::Sender<()>>,
    drained: Option<oneshot::Receiver<()>>,
    task: JoinHandle<()>,
}

impl Proxy {
    pub(super) fn start(process: &Process) -> io::Result<Self> {
        let upstream = Upstream::for_process(process)?;
        let reservation = TcpListener::bind(("127.0.0.1", 0))?;
        let port = reservation.local_addr()?.port();
        reservation.set_nonblocking(true)?;
        let listener = tokio::net::TcpListener::from_std(reservation.try_clone()?)?;
        let (stop, mut revoked) = oneshot::channel();
        let (finished, drained) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut connections = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = &mut revoked => break,
                    Some(_) = connections.join_next(), if !connections.is_empty() => (),
                    accepted = listener.accept(), if connections.len() < 64 => {
                        let Ok((mut client, _)) = accepted else { break };
                        connections.spawn(async move {
                            let Ok(Ok(mut server)) = timeout(Duration::from_secs(2), upstream.connect()).await else { return };
                            let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                        });
                    }
                }
            }
            connections.shutdown().await;
            let _ = finished.send(());
            // Reject queued and late connections while the old page may still exist.
            while let Ok((stream, _)) = listener.accept().await {
                drop(stream);
            }
        });
        Ok(Self {
            port,
            _reservation: reservation,
            stop: Some(stop),
            drained: Some(drained),
            task,
        })
    }

    pub(super) async fn revoke(&mut self) {
        self.stop.take();
        if let Some(drained) = &mut self.drained {
            let _ = drained.await;
            self.drained = None;
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::projects::worktrees::preview::{free_port, launch};
    use aleph_protocol::worktrees::{CommandPort, PreviewCommand};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn worktree_preview_ownership_proxy_checks_peer_and_revokes_live_streams() {
        let root = tempfile::tempdir().unwrap();
        let command = PreviewCommand {
            executable: "python3".into(),
            argv: vec![
                "-c".into(),
                r#"import http.server, os, time
class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path == '/live':
            self.connection.sendall(b'connected')
            self.server.server_close()
            open('released','w').close()
            time.sleep(20)
            return
        self.send_response(200)
        self.end_headers()
server = http.server.HTTPServer(('127.0.0.1',int(os.environ['PORT'])), Handler)
server.serve_forever()"#
                    .into(),
            ],
            relative_cwd: ".".into(),
            port: CommandPort::Env("PORT".into()),
            readiness_path: "/".into(),
        };
        let (mut process, mut proxy) =
            launch(&root.path().canonicalize().unwrap(), &command, free_port)
                .await
                .unwrap();
        let address = ("127.0.0.1", proxy.port);
        timeout(Duration::from_secs(5), async {
            let mut live = TcpStream::connect(address).await.unwrap();
            live.write_all(b"GET /live HTTP/1.0\r\n\r\n").await.unwrap();
            let mut bytes = [0; 9];
            live.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"connected");
            while !root.path().join("released").exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            let replacement = tokio::net::TcpListener::bind(("127.0.0.1", process.port))
                .await
                .unwrap();
            let mut page = TcpStream::connect(address).await.unwrap();
            page.write_all(b"GET /poll HTTP/1.0\r\nCookie: private\r\n\r\n")
                .await
                .unwrap();
            let (mut peer, _) = replacement.accept().await.unwrap();
            assert_eq!(peer.read(&mut bytes).await.unwrap(), 0);
            proxy.revoke().await;
            assert_eq!(live.read(&mut bytes).await.unwrap(), 0);
            assert!(TcpListener::bind(address).is_err());
            let mut late = TcpStream::connect(address).await.unwrap();
            assert_eq!(late.read(&mut bytes).await.unwrap(), 0);
            proxy.revoke().await;
        })
        .await
        .unwrap();
        assert!(process.stop().await);
    }
}
