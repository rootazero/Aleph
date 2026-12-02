use std::{
    fs,
    io::{Read, Write},
    process::{Command, Stdio},
};

use aleph_skills_provider_ipc::{
    domain::SkillSource, read_frame, write_frame, ObservationKey, ProviderReply, ProviderRequest,
    RootLayout, RootSpec, PROTOCOL_VERSION, PROVIDER_ID,
};

fn spawn() -> std::process::Child {
    Command::new(env!("CARGO_BIN_EXE_aleph-skills-provider"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn hello_identity_and_malformed_boundary() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(
        tmp.path().join("SKILL.md"),
        "---\nname: example\ndescription: Example\n---\nBody\n",
    )
    .unwrap();
    let mut child = spawn();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    write_frame(
        &mut stdin,
        &ProviderRequest::Hello {
            protocol_version: PROTOCOL_VERSION,
        },
    )
    .unwrap();
    assert_eq!(
        read_frame(&mut stdout).unwrap(),
        Some(ProviderReply::Hello {
            protocol_version: PROTOCOL_VERSION,
            provider: PROVIDER_ID.into()
        })
    );
    let request = ProviderRequest::Catalog {
        key: ObservationKey {
            scope: "test".into(),
            input_revision: 1,
        },
        roots: vec![RootSpec {
            id: "test".into(),
            path: tmp.path().to_path_buf().into(),
            layout: RootLayout::Directory,
            source: SkillSource::Global,
            optional: false,
        }],
    };
    write_frame(&mut stdin, &request).unwrap();
    let Some(ProviderReply::Catalog(observation)) = read_frame(&mut stdout).unwrap() else {
        panic!("expected a catalog frame")
    };
    assert!(observation.complete);
    let entry = &observation.entries[0];
    write_frame(
        &mut stdin,
        &ProviderRequest::Read {
            ticket: entry.ticket.clone(),
        },
    )
    .unwrap();
    let Some(ProviderReply::Read(document)) = read_frame(&mut stdout).unwrap() else {
        panic!("expected a document frame")
    };
    document.validate(entry).unwrap();
    write_frame(&mut stdin, &ProviderRequest::Shutdown).unwrap();
    assert_eq!(
        read_frame(&mut stdout).unwrap(),
        Some(ProviderReply::Shutdown)
    );
    drop(stdin);
    assert_eq!(read_frame::<_, ProviderReply>(&mut stdout).unwrap(), None);
    assert!(child.wait().unwrap().success());

    let mut child = spawn();
    write_frame(
        child.stdin.as_mut().unwrap(),
        &ProviderRequest::Hello {
            protocol_version: PROTOCOL_VERSION + 1,
        },
    )
    .unwrap();
    assert!(matches!(
        read_frame(child.stdout.as_mut().unwrap()).unwrap(),
        Some(ProviderReply::Error(
            aleph_skills_provider_ipc::WireError::ProtocolVersion
        ))
    ));
    assert!(!child.wait().unwrap().success());
    assert_eq!(
        read_frame::<_, ProviderReply>(child.stdout.as_mut().unwrap()).unwrap(),
        None
    );

    let mut child = spawn();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(&[10, 0, 0, 0, b'{']).unwrap();
    drop(stdin);
    let mut output = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut output)
        .unwrap();
    assert!(output.is_empty());
    assert!(!child.wait().unwrap().success());
}
