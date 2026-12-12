use super::*;
use aleph_desktop::computer_use_ipc::write_response;
use aleph_protocol::desktop_bridge::methods::ax::{
    AxMutation, AxReferenceAction, NativeAxReference,
};
use std::sync::atomic::AtomicUsize;
use tokio::io::{duplex, DuplexStream};

fn connection() -> (Owner<tokio::io::WriteHalf<DuplexStream>>, DuplexStream) {
    let (core, provider) = duplex(4096);
    let (mut input, output) = tokio::io::split(core);
    let (frames, received) = mpsc::channel(4);
    let (_, incoming) = mpsc::channel(4);
    tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut input).await {
            if frames.send(frame).await.is_err() {
                break;
            }
        }
    });
    (
        Owner {
            stdin: output,
            received,
            incoming,
            stop: CancellationToken::new(),
            escape: Arc::new(AtomicU64::new(0)),
            sequence: 0,
        },
        provider,
    )
}

#[tokio::test]
async fn computer_use_transport_rejects_wrong_generation_in_handshake() {
    let (mut owner, mut peer) = connection();
    let identity = ProviderIdentity {
        protocol: 1,
        revision: "26.12.1".into(),
        generation: 9,
    };
    let peer = tokio::spawn(async move {
        let ProviderFrame::Hello { mut identity } = read_frame(&mut peer).await.unwrap() else {
            panic!("missing hello");
        };
        identity.generation += 1;
        write_frame(
            &mut peer,
            &ProviderFrame::Ready {
                identity,
                capabilities: Default::default(),
            },
        )
        .await
        .unwrap();
    });
    assert_eq!(
        owner.handshake(identity).await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    peer.await.unwrap();
}

fn mutation(
    guard: AxSubmissionGuard,
) -> (
    Invocation,
    oneshot::Receiver<Result<ProviderResponse, ComputerUseError>>,
) {
    let (reply, outcome) = oneshot::channel();
    let action = AxReferenceAction {
        reference: NativeAxReference {
            lease: "lease".into(),
            index: 0,
        },
        mutation: AxMutation::Perform {
            action: "AXPress".into(),
        },
    };
    (
        Invocation {
            request: ProviderRequest {
                call_id: 0,
                generation: 9,
                session: None,
                operation: ProviderOperation::ActOnReference {
                    request: action,
                    target: None,
                },
            },
            authorize: Some(guard),
            reply,
            protection: InvocationProtection::Ordinary {
                _guard: Arc::new(RwLock::new(())).try_read_owned().unwrap(),
            },
        },
        outcome,
    )
}

async fn preflight(peer: &mut DuplexStream) -> u64 {
    let ProviderFrame::Request { request } = read_frame(peer).await.unwrap() else {
        panic!("missing request");
    };
    assert_eq!(request.generation, 9);
    let call_id = request.call_id;
    write_frame(peer, &ProviderFrame::Preflight { call_id })
        .await
        .unwrap();
    call_id
}

#[tokio::test]
async fn computer_use_submission_does_not_retry_after_permit_and_eof() {
    let (mut owner, mut peer) = connection();
    let claims = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&claims);
    let (call, outcome) = mutation(AxSubmissionGuard::new(move || async move {
        observed.fetch_add(1, Ordering::SeqCst);
        true
    }));
    let peer = tokio::spawn(async move {
        let call_id = preflight(&mut peer).await;
        assert!(
            matches!(read_frame(&mut peer).await.unwrap(), ProviderFrame::Commit { call_id: received, permit: true } if received == call_id)
        );
    });
    assert!(owner.invoke(call).await.is_err());
    assert!(matches!(
        outcome.await.unwrap().unwrap(),
        Err(DesktopError::AxReference {
            code: AxReferenceError::NativeActionUnsettled,
            ..
        })
    ));
    assert_eq!(claims.load(Ordering::SeqCst), 1);
    peer.await.unwrap();
}

#[tokio::test]
async fn computer_use_submission_refuses_revoked_claim_and_foreign_response() {
    let (mut owner, mut peer) = connection();
    let (call, outcome) = mutation(AxSubmissionGuard::new(|| async { false }));
    let peer = tokio::spawn(async move {
        let call_id = preflight(&mut peer).await;
        assert!(
            matches!(read_frame(&mut peer).await.unwrap(), ProviderFrame::Commit { call_id: received, permit: false } if received == call_id)
        );
        let foreign = Err(DesktopError::BridgeFailed("foreign response".into()));
        write_response(&mut peer, call_id + 1, &foreign)
            .await
            .unwrap();
    });
    assert_eq!(
        owner.invoke(call).await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(matches!(
        outcome.await.unwrap(),
        Err(ComputerUseError::Unavailable(_))
    ));
    peer.await.unwrap();
}

#[tokio::test]
async fn native_consent_drains_desktop_work_and_blocks_new_operations() {
    let (commands, mut incoming) = mpsc::channel(4);
    let (_settle, settled) = watch::channel(None);
    let runtime = Arc::new(Companion {
        identity: ProviderIdentity {
            protocol: COMPUTER_USE_PROVIDER_PROTOCOL,
            revision: "fixture".into(),
            generation: 9,
        },
        capabilities: ProviderCapabilities::default(),
        commands,
        stop: CancellationToken::new(),
        settled,
        escape: Arc::new(AtomicU64::new(0)),
        automation: Arc::new(RwLock::new(())),
    });
    let request = || ProviderRequest {
        call_id: 0,
        generation: 9,
        session: None,
        operation: ProviderOperation::WindowList,
    };
    let ordinary = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.invoke(request(), None).await }
    });
    let in_flight = incoming.recv().await.unwrap();
    ordinary.abort();
    assert!(ordinary.await.unwrap_err().is_cancelled());

    let isolating = tokio::spawn({
        let runtime = runtime.clone();
        async move { runtime.isolate_shell_consent().await }
    });
    assert!(time::timeout(Duration::from_millis(20), incoming.recv())
        .await
        .is_err());
    drop(in_flight);
    let release = incoming.recv().await.unwrap();
    assert!(matches!(
        release.request.operation,
        ProviderOperation::ReleaseInputs { session: None }
    ));
    release.reply.send(Ok(Ok(OperationResult::Unit))).unwrap();
    let guard = isolating.await.unwrap().unwrap();
    assert!(runtime.invoke(request(), None).await.is_err());
    assert!(incoming.try_recv().is_err());
    drop(guard);
    // The provider still owns its copy until the release invocation is retired.
    assert!(runtime.invoke(request(), None).await.is_err());
    drop(release.protection);

    let after = tokio::spawn(async move { runtime.invoke(request(), None).await });
    let invocation = incoming.recv().await.unwrap();
    invocation
        .reply
        .send(Ok(Ok(OperationResult::Unit)))
        .unwrap();
    assert!(after.await.unwrap().is_ok());
}
