use std::{io::ErrorKind, num::NonZeroU64, path::PathBuf};

use aleph_browser_provider_ipc::config::{BrowserDriver, BrowserSystemConfig, ProfileConfig};
use aleph_browser_provider_ipc::{
    AuthorizedProfile, BulkEndpoint, CONTROL_FRAME_LIMIT, Hello, Operation, PROTOCOL_VERSION,
    ProfileScope, Ready, Reply, ReplyEnvelope, Request, RequestEnvelope, StagedUpload,
    TransferChunk, TransferId, TransferManifest, ValidationError, read_frame, write_frame,
};
use aleph_slot_api::browser::{BrowserOperation, BrowserReply, RecordStartOptions};
use tokio::io::AsyncWriteExt;

fn request(operation: Operation) -> RequestEnvelope {
    RequestEnvelope {
        generation: 2,
        id: 1,
        request: Request::Execute {
            profile: AuthorizedProfile {
                name: "default".into(),
                scope: ProfileScope::Principal {
                    id: "u-alice".into(),
                },
            },
            operation,
        },
    }
}

fn transfer(id: u64) -> TransferId {
    TransferId(NonZeroU64::new(id).unwrap())
}

#[test]
fn handshake_binds_protocol_revision_generation_and_config_ack() {
    let mut hello = Hello {
        protocol: PROTOCOL_VERSION + 1,
        generation: 2,
        revision: "0.2.1".into(),
        config_revision: 12,
        settings: Default::default(),
        bulk: BulkEndpoint {
            addr: "127.0.0.1:1023".parse().unwrap(),
            challenge: [9; 32],
        },
    };
    assert_eq!(hello.validate("0.2.1"), Err(ValidationError::Protocol));
    hello.protocol = PROTOCOL_VERSION;
    assert_eq!(hello.validate("0.2.0"), Err(ValidationError::Revision));
    assert!(hello.validate("0.2.1").is_ok());
    let mut ready = Ready {
        protocol: PROTOCOL_VERSION,
        generation: 1,
        revision: hello.revision.clone(),
        config_revision: hello.config_revision,
    };
    assert_eq!(ready.validate(&hello), Err(ValidationError::Generation));
    ready.generation = hello.generation;
    ready.config_revision += 1;
    assert_eq!(ready.validate(&hello), Err(ValidationError::Revision));
}

#[test]
fn request_rejects_wrong_generation_and_composed_profile() {
    let mut envelope = request(Operation::Browser {
        operation: BrowserOperation::ListTabs {},
    });
    assert!(envelope.validate(2).is_ok());
    assert_eq!(envelope.validate(1), Err(ValidationError::Generation));
    envelope.id = 0;
    assert_eq!(envelope.validate(2), Err(ValidationError::Id));
    envelope.id = 1;
    let Request::Execute {
        ref mut profile, ..
    } = envelope.request
    else {
        unreachable!()
    };
    profile.name = "default__u-owner".into();
    assert_eq!(envelope.validate(2), Err(ValidationError::Profile));
}

#[test]
fn passive_profile_admission_preserves_default_aliases_and_owner_boundary() {
    let mut settings = BrowserSystemConfig::default();
    settings
        .profiles
        .insert("office".into(), ProfileConfig::default());
    let owner = ProfileScope::MachineOwner;
    let member = ProfileScope::Principal {
        id: "u-alice".into(),
    };
    let profile = |name: &str, scope: ProfileScope| AuthorizedProfile {
        name: name.into(),
        scope,
    };
    assert_eq!(
        profile("default", member.clone())
            .configured_profile(&settings)
            .unwrap()
            .driver,
        BrowserDriver::Cdp
    );
    assert_eq!(
        profile("user", owner.clone())
            .configured_profile(&settings)
            .unwrap()
            .driver,
        BrowserDriver::ExistingSession
    );
    assert!(
        profile("user", member.clone())
            .configured_profile(&settings)
            .is_err()
    );
    assert!(
        profile("default__u-alice", owner.clone())
            .configured_profile(&settings)
            .is_err()
    );
    assert!(
        profile("missing", owner)
            .configured_profile(&settings)
            .is_err()
    );
    assert!(
        profile("office", member)
            .configured_profile(&settings)
            .is_ok()
    );
}

#[test]
fn engine_switch_carries_an_explicit_clean_start_choice() {
    let request = Request::SwitchEngine {
        profile: AuthorizedProfile {
            name: "default".into(),
            scope: ProfileScope::MachineOwner,
        },
        engine: aleph_slot_api::browser::Engine::Chromium,
        migrate: false,
    };
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(value["migrate"], false);
    assert!(matches!(
        serde_json::from_value(value).unwrap(),
        Request::SwitchEngine { migrate: false, .. }
    ));
}

#[test]
fn principal_scope_cannot_select_owner_alias() {
    for actor in ["", "global", "u-owner", "u-alice__u-owner", "../u-owner"] {
        let profile = AuthorizedProfile {
            name: "default".into(),
            scope: ProfileScope::Principal { id: actor.into() },
        };
        assert_eq!(
            profile.validate(),
            Err(ValidationError::Profile),
            "{actor:?}"
        );
    }
}

#[test]
fn filesystem_operations_require_transfer_ids() {
    let raw_path = PathBuf::from("/host/workspace/secret");
    for operation in [
        BrowserOperation::SaveState {
            _path: raw_path.clone(),
        },
        BrowserOperation::LoadState {
            _path: raw_path.clone(),
        },
        BrowserOperation::Pdf {
            _tab_id: "tab".into(),
            _output_path: raw_path.clone(),
        },
        BrowserOperation::Upload {
            tab_id: "tab".into(),
            target: None,
            paths: vec![raw_path.display().to_string()],
        },
        BrowserOperation::RecordStart {
            tab_id: "tab".into(),
            options: RecordStartOptions {
                path: Some(raw_path),
                ..Default::default()
            },
        },
    ] {
        assert_eq!(
            request(Operation::Browser { operation }).validate(2),
            Err(ValidationError::Artifact)
        );
    }
    let mut envelope = request(Operation::Upload {
        tab_id: "tab".into(),
        target: None,
        files: vec![StagedUpload {
            transfer: transfer(7),
            basename: "image.png".into(),
        }],
    });
    assert!(envelope.validate(2).is_ok());
    let Request::Execute {
        operation: Operation::Upload { ref mut files, .. },
        ..
    } = envelope.request
    else {
        unreachable!()
    };
    files[0].basename = "../secret".into();
    assert_eq!(envelope.validate(2), Err(ValidationError::Artifact));
}

#[test]
fn reply_correlates_with_one_pending_request() {
    let envelope = ReplyEnvelope {
        generation: 2,
        id: 1,
        reply: Reply::Executed {
            value: BrowserReply::ListTabs { value: vec![] },
            artifact: None,
            effect: None,
            receipt: None,
        },
    };
    let json = serde_json::to_string(&envelope).unwrap();
    let envelope: ReplyEnvelope = serde_json::from_str(&json).unwrap();
    assert!(envelope.validate(2, 1).is_ok());
    assert_eq!(envelope.validate(1, 1), Err(ValidationError::Generation));
    assert_eq!(envelope.validate(2, 3), Err(ValidationError::Id));
}

#[test]
fn native_failure_preserves_its_recovery_class() {
    use aleph_browser_provider_ipc::{Failure, FailureKind};
    use aleph_slot_api::browser::{BrowserError, BrowserFailureClass, StaleReason};

    let error = BrowserError::StaleRef {
        ref_id: "e11".into(),
        reason: StaleReason::Navigated,
    };
    let failure = Failure::from_browser(FailureKind::Browser, &error);
    let decoded: Failure = serde_json::from_slice(&serde_json::to_vec(&failure).unwrap()).unwrap();
    assert_eq!(decoded.browser_class, Some(BrowserFailureClass::StaleRef));
    assert_eq!(decoded.detail, error.to_string());
}

#[tokio::test]
async fn framing_round_trip_and_clean_eof() {
    let envelope = request(Operation::LoadState {
        source: transfer(3),
    });
    let (mut writer, mut reader) = tokio::io::duplex(1024);
    write_frame(&mut writer, &envelope, CONTROL_FRAME_LIMIT)
        .await
        .unwrap();
    writer.shutdown().await.unwrap();
    let decoded = read_frame::<RequestEnvelope>(&mut reader, CONTROL_FRAME_LIMIT)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(decoded.request, Request::Execute { operation: Operation::LoadState { source }, .. } if source == transfer(3))
    );
    assert!(
        read_frame::<RequestEnvelope>(&mut reader, CONTROL_FRAME_LIMIT)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn rejects_oversize_before_body_and_partial_or_invalid_frames() {
    let oversized = (CONTROL_FRAME_LIMIT + 1).to_be_bytes();
    assert_eq!(
        read_frame::<RequestEnvelope>(&mut oversized.as_slice(), CONTROL_FRAME_LIMIT)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    assert_eq!(
        read_frame::<RequestEnvelope>(&mut b"\0\0\0\x02{".as_slice(), 64)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::UnexpectedEof
    );
    assert_eq!(
        read_frame::<RequestEnvelope>(&mut b"\0\0\0\x01{".as_slice(), 64)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::InvalidData
    );
    let mut sink = Vec::new();
    assert!(write_frame(&mut sink, &"oversized", 4).await.is_err());
    assert!(sink.is_empty());
}

#[test]
fn transfer_chunk_round_trips_and_must_fit_exact_manifest() {
    let manifest = TransferManifest {
        transfer: transfer(7),
        len: 4,
        sha256: [0; 32],
    };
    let mut chunk = TransferChunk {
        transfer: transfer(7),
        offset: 1,
        bytes: vec![0, 2, 255],
    };
    let bytes = serde_json::to_vec(&chunk).unwrap();
    assert_eq!(
        serde_json::from_slice::<TransferChunk>(&bytes).unwrap(),
        chunk
    );
    assert_eq!(chunk.next_offset(&manifest, 1), Some(4));
    assert_eq!(chunk.next_offset(&manifest, 0), None);
    chunk.bytes.push(0);
    assert_eq!(chunk.next_offset(&manifest, 1), None);
}
