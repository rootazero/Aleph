use source_scan::*;
use std::fs;
use std::path::Path;
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let protocol = root.join("shared/protocol");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(protocol.join("src")).unwrap();
    fs::write(
        root.join("src/mod.rs"),
        r#"use aleph_protocol::sample::EVENT as ALIAS;
fn go(registry: &mut HandlerRegistry) {
    registry.register("always", h);
    registry.register(ALIAS, h);
    TopicEvent::new(ALIAS, ());
}
"#,
    )
    .unwrap();
    fs::write(
        protocol.join("src/sample.rs"),
        r#"pub const EVENT: &str = "via.alias";"#,
    )
    .unwrap();
    let target = protocol.join("parent.rs");
    std::os::unix::fs::symlink(&target, protocol.join("src.rs")).unwrap();
    let read = || {
        let (hits, unknown) = method_census::tests::sweep_rpc_methods();
        let topics = source_census::all_topic_producers();
        println!("{hits:?} {unknown:?} {topics:?}");
        assert!(hits.contains_key("always"));
        assert_eq!(topics.len(), 1);
        (
            hits.contains_key("via.alias"),
            unknown.len(),
            topics[0].topic.clone(),
        )
    };
    assert_eq!(read(), (true, 0, Some("via.alias".to_owned())));
    fs::write(target, "#[cfg(test)]\nmod sample;").unwrap();
    assert_eq!(read(), (false, 1, None));
}
