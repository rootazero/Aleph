use super::*;
use std::io::Cursor;

fn observation() -> (ObservationKey, RootSpec, SkillDocument) {
    let key = ObservationKey {
        scope: "session:29".into(),
        input_revision: 5,
    };
    let root = RootSpec {
        id: "plugin:example".into(),
        path: std::env::current_dir().unwrap().join("skills").into(),
        layout: RootLayout::Directory,
        source: SkillSource::Plugin(domain::PluginId::new("example")),
        optional: false,
    };
    let source_text = "---\nname: Example\n---\nExample instructions.\n".to_owned();
    let doc = SkillDocument {
        ticket: SkillTicket {
            key: key.clone(),
            root_id: root.id.clone(),
            relative_manifest_path: PathBuf::from("example").join("SKILL.md").into(),
            digest: manifest_digest(source_text.as_bytes()),
        },
        manifest: SkillManifest::new(
            "example",
            "Example",
            "An example",
            "Example instructions.",
            root.source.clone(),
        ),
        source_text,
        resources: vec![PathBuf::from("references").join("how-to.md").into()],
    };
    (key, root, doc)
}

#[test]
fn catalog_shape_and_document_share_one_identity() {
    let (key, root, doc) = observation();
    let summary = SkillSummary {
        metadata: doc.manifest.metadata().clone(),
        ticket: doc.ticket.clone(),
        unique_source: true,
    };
    let mut catalog = CatalogObservation {
        key: key.clone(),
        complete: true,
        entries: vec![summary.clone()],
        issues: vec![],
    };
    assert_eq!(catalog.validate(&key, std::slice::from_ref(&root)), Ok(()));
    assert_eq!(doc.validate(&summary), Ok(()));

    catalog.entries.push(summary.clone());
    assert_eq!(
        catalog.validate(&key, std::slice::from_ref(&root)),
        Err(WireError::InvalidObservation)
    );
    catalog.entries.pop();
    catalog.entries[0].ticket.relative_manifest_path = PathBuf::from("../SKILL.md").into();
    assert_eq!(
        catalog.validate(&key, std::slice::from_ref(&root)),
        Err(WireError::InvalidObservation)
    );
    catalog.entries[0] = summary.clone();
    catalog.entries[0].metadata.source = SkillSource::Bundled;
    assert_eq!(
        catalog.validate(&key, &[root]),
        Err(WireError::InvalidObservation)
    );

    let mut tampered = doc;
    tampered.source_text.push_str("Changed.");
    assert_eq!(
        tampered.validate(&summary),
        Err(WireError::InvalidObservation)
    );
}

#[test]
fn framed_requests_and_replies_have_clean_stream_boundaries() {
    let (key, root, doc) = observation();
    let first = ProviderRequest::Catalog {
        key,
        roots: vec![root],
    };
    let second = ProviderReply::Read(Box::new(doc));
    let mut data = Vec::new();
    write_frame(&mut data, &first).unwrap();
    write_frame(&mut data, &second).unwrap();
    let mut stream = Cursor::new(data);
    assert_eq!(read_frame(&mut stream).unwrap(), Some(first));
    assert_eq!(read_frame(&mut stream).unwrap(), Some(second));
    assert_eq!(read_frame::<_, ProviderRequest>(&mut stream).unwrap(), None);
}

#[test]
fn malformed_frames_fail_without_unbounded_allocation() {
    let over_limit = (MAX_FRAME_BYTES as u32 + 1).to_le_bytes();
    assert_eq!(
        read_frame::<_, ProviderRequest>(&over_limit[..]),
        Err(WireError::FrameTooLarge)
    );
    for malformed in [&[1, 0][..], &[0; 4], &[2, 0, 0, 0, b'{']] {
        assert_eq!(
            read_frame::<_, ProviderRequest>(malformed),
            Err(WireError::InvalidFrame)
        );
    }
    assert_eq!(
        decode_frame_body::<ProviderRequest>(br#"{"hello":{"protocol_version":1,"extra":false}}"#),
        Err(WireError::InvalidFrame)
    );
    assert_eq!(
        encode_frame_body(&"a".repeat(MAX_FRAME_BYTES)),
        Err(WireError::FrameTooLarge)
    );
}

#[cfg(unix)]
#[test]
fn non_unicode_unix_path_round_trips() {
    use std::os::unix::ffi::OsStringExt;
    let native = PathBuf::from(OsString::from_vec(b"plugin-\xff/SKILL.md".to_vec()));
    let path: WirePath = native.clone().into();
    let bytes = encode_frame_body(&path).unwrap();
    let decoded: WirePath = decode_frame_body(&bytes).unwrap();
    assert!(decoded.is_relative_file());
    assert_eq!(PathBuf::from(decoded), native);
}
