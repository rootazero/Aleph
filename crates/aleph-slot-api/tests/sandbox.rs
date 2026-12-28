use aleph_slot_api::sandbox::{
    AdapterFrame, CoreFrame, Manifest, MAX_FRAME_BYTES, MAX_OUTPUT_CHUNK_BYTES, PROTOCOL,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

const EXECUTE: &str = include_str!("../../../qa/sandbox/reference-adapter/execute.json");
const MANIFEST: &str = r#"{"id":"reference","protocol":"aleph.sandbox.v1","entry":"sandbox_reference","modes":["bash"],"policy_features":["environment","filesystem","protected_paths","network_none","subprocess","resource_limits"]}"#;

fn round_trip<T: DeserializeOwned + Serialize>(value: Value) {
    let wire = serde_json::to_vec(&value).unwrap();
    let decoded: T = serde_json::from_slice(&wire).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), value);
}

fn reject<T: DeserializeOwned>(value: Value) {
    assert!(
        serde_json::from_value::<T>(value.clone()).is_err(),
        "accepted {value}"
    );
}

fn execute() -> Value {
    serde_json::from_str(EXECUTE).unwrap()
}

#[test]
fn sandbox_manifest_and_handshake_are_fixed_v1_objects() {
    assert_eq!(PROTOCOL, "aleph.sandbox.v1");
    assert_eq!(MAX_FRAME_BYTES, 1_048_576);
    assert_eq!(MAX_OUTPUT_CHUNK_BYTES, 65_536);
    let mut declaration: Value = serde_json::from_str(MANIFEST).unwrap();
    let fixture: Value = serde_json::from_str(include_str!(
        "../../../qa/sandbox/reference-adapter/manifest.json"
    ))
    .unwrap();
    assert_eq!(declaration, fixture);
    round_trip::<Manifest>(declaration.clone());
    round_trip::<CoreFrame>(json!({"type":"hello","protocol":"aleph.sandbox.v1","id":"reference"}));
    declaration.as_object_mut().unwrap().remove("entry");
    declaration["type"] = json!("ready");
    round_trip::<AdapterFrame>(declaration.clone());
    for (key, bad) in [
        ("protocol", json!("aleph.sandbox.v2")),
        ("id", json!("native")),
        ("modes", json!([])),
        ("policy_features", json!(["filesystem", "filesystem"])),
        ("entry", json!("extra")),
    ] {
        let mut value = declaration.clone();
        value[key] = bad;
        reject::<AdapterFrame>(value);
    }
    reject::<CoreFrame>(json!({"type":"hello","protocol":"v1","id":"reference"}));
}

#[test]
fn sandbox_manifest_rejects_unsafe_identity_entry_and_capabilities() {
    for (key, invalid) in [
        (
            "id",
            json!(["", "native", "1abc", "A", "a.b", "a_", "é", "a".repeat(49)]),
        ),
        (
            "entry",
            json!([
                "",
                ".",
                "./bin",
                "..",
                "a/../b",
                "a//b",
                "bin/",
                "/bin",
                "C:/bin",
                "C:bin",
                "a\\b",
                "a\0b",
                "bin:stream",
                ".. /bin"
            ]),
        ),
        ("protocol", json!(["aleph.sandbox.v0", null])),
        ("modes", json!([[], ["bash", "bash"], ["shell"]])),
        (
            "policy_features",
            json!([[], ["network_none", "network_none"], ["future"]]),
        ),
        ("unknown", json!([true])),
    ] {
        for bad in invalid.as_array().unwrap() {
            let mut value: Value = serde_json::from_str(MANIFEST).unwrap();
            value[key] = bad.clone();
            reject::<Manifest>(value);
        }
    }
    let mut value: Value = serde_json::from_str(MANIFEST).unwrap();
    value["id"] = json!(format!("a-{}", "1".repeat(46)));
    value["entry"] = json!("bin/app.exe");
    value["modes"] = json!(["bash", "code_exec"]);
    round_trip::<Manifest>(value);
}

#[test]
fn sandbox_execute_preserves_explicit_policies_and_bytes() {
    round_trip::<CoreFrame>(execute());
    for policy in [
        json!({"type":"allow_all"}),
        json!({"type":"allow_hosts","hosts":["example.invalid","::1"]}),
        json!({"type":"loopback_ports","ports":[80,65535]}),
    ] {
        let mut value = execute();
        value["network"] = policy;
        value["mode"] = json!("code_exec");
        value["stdin_base64"] = json!("AP8=");
        value["cpu_quota_percent"] = json!(200);
        value["max_memory_mb"] = Value::Null;
        value["max_pids"] = Value::Null;
        round_trip::<CoreFrame>(value);
    }
    round_trip::<CoreFrame>(json!({"type":"cancel","execution_id":"case-1"}));
}

#[test]
fn sandbox_execute_never_defaults_missing_policy_or_ignores_extra_fields() {
    for key in execute().as_object().unwrap().keys() {
        let mut value = execute();
        value.as_object_mut().unwrap().remove(key);
        reject::<CoreFrame>(value);
    }
    for (key, bad) in [
        ("mode", json!("managed")),
        ("cwd", json!("../escape")),
        ("workspace_root", json!("relative")),
        ("execution_id", json!(" ")),
        ("program", json!("")),
        ("stdin_base64", json!("???")),
        (
            "env",
            json!([{"name":"K","value":"1"},{"name":"K","value":"2"}]),
        ),
        ("remaining_ms", json!(0)),
        ("provider_generation", json!(1)),
        ("network", json!({"type":"none","ports":[]})),
        ("network", json!({"type":"allow_hosts","hosts":[]})),
        ("network", json!({"type":"loopback_ports","ports":[0]})),
    ] {
        let mut value = execute();
        value[key] = bad;
        reject::<CoreFrame>(value);
    }
    for key in [
        "read",
        "write",
        "protected_read_paths",
        "protected_write_paths",
        "unknown",
    ] {
        let mut value = execute();
        value["filesystem"][key] = json!(["/host"]);
        reject::<CoreFrame>(value);
    }
    assert!(serde_json::from_str::<CoreFrame>(
        &EXECUTE.replace("\"max_pids\": 1", "\"max_pids\": 1, \"max_pids\": null")
    )
    .is_err());
}

fn output(bytes: &str) -> Value {
    json!({"type":"output","execution_id":"case-1","stream":"stdout","bytes_base64":bytes})
}

#[test]
fn sandbox_output_requires_canonical_bounded_base64_on_both_streams() {
    round_trip::<AdapterFrame>(output("AP8="));
    round_trip::<AdapterFrame>(
        json!({"type":"output","execution_id":"case-1","stream":"stderr","bytes_base64":"AQ=="}),
    );
    for bad in [
        "@AAA", "TQ", "=AAA", "AA=A", "AAA===", "AB==", "AAB=", "\nAAA",
    ] {
        reject::<AdapterFrame>(output(bad));
    }
    let prefix = "AAAA".repeat(65_536 / 3);
    round_trip::<AdapterFrame>(output(&format!("{prefix}AA==")));
    reject::<AdapterFrame>(output(&format!("{prefix}AAA=")));
}

#[test]
fn sandbox_events_have_closed_status_reason_and_cleanup() {
    round_trip::<AdapterFrame>(json!({"type":"started","execution_id":"case-1"}));
    round_trip::<AdapterFrame>(
        json!({"type":"rejected","execution_id":"case-1","reason":"unsupported_policy","cleanup":"not_started"}),
    );
    let mut finished = json!({"type":"finished","execution_id":"case-1","status":{"type":"exited","exit_code":0},"cleanup":"confirmed","stdout_truncated_bytes":0,"stderr_truncated_bytes":1,"drain_incomplete":false});
    round_trip::<AdapterFrame>(finished.clone());
    finished["cleanup"] = json!("unconfirmed");
    for status in [
        json!({"type":"cancelled"}),
        json!({"type":"timed_out"}),
        json!({"type":"signalled","signal":9}),
        json!({"type":"failed","reason":"execution_failed"}),
    ] {
        finished["status"] = status;
        round_trip::<AdapterFrame>(finished.clone());
    }
    for bad in [
        json!({"type":"exited"}),
        json!({"type":"cancelled","exit_code":0}),
        json!({"type":"failed","reason":"text"}),
    ] {
        finished["status"] = bad;
        reject::<AdapterFrame>(finished.clone());
    }
    reject::<AdapterFrame>(json!({"type":"started","execution_id":"case-1","extra":1}));
    reject::<AdapterFrame>(
        json!({"type":"rejected","execution_id":"case-1","reason":"unsupported_policy","cleanup":"confirmed"}),
    );
}

#[test]
fn sandbox_records_are_objects_and_enums_are_plain_strings() {
    reject::<Manifest>(json!([
        "reference",
        "aleph.sandbox.v1",
        "bin",
        ["bash"],
        ["filesystem"]
    ]));
    let mut value = execute();
    value["env"] = json!([["LANG", "C"]]);
    reject::<CoreFrame>(value);
    let mut value = execute();
    value["filesystem"] = json!([["."], [], [], [], []]);
    reject::<CoreFrame>(value);
    let mut value = execute();
    value["mode"] = json!({"bash":null});
    reject::<CoreFrame>(value);
}

#[test]
fn sandbox_process_count_is_distinct_from_pid_quota() {
    let mut value = execute();
    value["max_active_processes"] = json!(8);
    value["max_pids"] = json!(200);
    round_trip::<CoreFrame>(value);
}

#[test]
fn sandbox_rejects_positional_frames_and_direct_manifest_deserialization() {
    reject::<CoreFrame>(json!(["hello", "aleph.sandbox.v1", "reference"]));
    reject::<AdapterFrame>(json!(["started", "case-1"]));
    let json = r#"["reference","aleph.sandbox.v1","bin",["bash"],["filesystem"]]"#;
    assert!(Manifest::deserialize(&mut serde_json::Deserializer::from_str(json)).is_err());
}

const FINISHED: &str = r#"{"type":"finished","execution_id":"case-1","status":{"type":"exited","exit_code":0},"cleanup":"confirmed","stdout_truncated_bytes":0,"stderr_truncated_bytes":0,"drain_incomplete":false}"#;

#[test]
fn sandbox_execute_requires_string_network_tag_in_raw_frame() {
    let raw = EXECUTE.replace(r#"{"type": "none"}"#, r#"{"type":1}"#);
    assert!(
        serde_json::from_slice::<CoreFrame>(raw.as_bytes()).is_err(),
        "accepted network ordinal 1"
    );
    let duplicate = EXECUTE.replace(
        r#"{"type": "none"}"#,
        r#"{"type":"none","type":"allow_all"}"#,
    );
    assert!(serde_json::from_slice::<CoreFrame>(duplicate.as_bytes()).is_err());
    let valid = EXECUTE.replace(r#"{"type": "none"}"#, r#"{"type":"allow_all"}"#);
    assert!(serde_json::from_slice::<CoreFrame>(valid.as_bytes()).is_ok());
}

#[test]
fn sandbox_finished_requires_string_status_tag_in_raw_frame() {
    let raw = FINISHED.replace(r#""exited""#, "0");
    assert!(
        serde_json::from_slice::<AdapterFrame>(raw.as_bytes()).is_err(),
        "accepted status ordinal 0"
    );
    let duplicate = FINISHED.replace(r#""exited""#, r#""exited","type":"exited""#);
    assert!(serde_json::from_slice::<AdapterFrame>(duplicate.as_bytes()).is_err());
    assert!(serde_json::from_slice::<AdapterFrame>(FINISHED.as_bytes()).is_ok());
}

#[test]
fn sandbox_other_frame_and_enum_tags_reject_numeric_ordinals() {
    for raw in [
        EXECUTE.replace(r#""execute""#, "1"),
        EXECUTE.replace(r#""bash""#, "0"),
    ] {
        assert!(
            serde_json::from_slice::<CoreFrame>(raw.as_bytes()).is_err(),
            "accepted {raw}"
        );
    }
    for raw in [
        FINISHED.replace(r#""finished""#, "4"),
        FINISHED.replace(r#""confirmed""#, "0"),
        FINISHED.replace(r#""exited","exit_code":0"#, r#""failed","reason":0"#),
        r#"{"type":"output","execution_id":"case-1","stream":0,"bytes_base64":"AQ=="}"#.into(),
        r#"{"type":"rejected","execution_id":"case-1","reason":0,"cleanup":"not_started"}"#.into(),
        r#"{"type":"rejected","execution_id":"case-1","reason":"unsupported_policy","cleanup":0}"#.into(),
        r#"{"type":"ready","id":"reference","protocol":"aleph.sandbox.v1","modes":[0],"policy_features":["filesystem"]}"#.into(),
        r#"{"type":"ready","id":"reference","protocol":"aleph.sandbox.v1","modes":["bash"],"policy_features":[0]}"#.into(),
    ] {
        assert!(serde_json::from_slice::<AdapterFrame>(raw.as_bytes()).is_err(), "accepted {raw}");
    }
}
