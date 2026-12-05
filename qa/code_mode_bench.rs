//! Local comparison of individual tool results and Code Mode result projection.
//! The Python entry point compiles this fixture with the production QuickJS adapter.

use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    time::{Duration, Instant},
};

use runtime::{CodeModeRuntime, HostOperation, HostReply};

const FILES: usize = 16;
const BODY_BYTES: usize = 8192;
const SCRIPT: &str = r#"
const { output: { files } } = await call("fixture/list", {});
const rows = [];
for (let i = 0; i < files.length; i += 4) {
  const results = await Promise.all(files.slice(i, i + 4).map(path => call("fixture/read", { path })));
  for (const { output: { path, body } } of results) rows.push({ path, bytes: body.length });
}
emit(rows);
"#;

fn host(root: &Path, name: &str, input: &Value) -> Value {
    match name {
        "fixture/list" => json!({"files": names().collect::<Vec<_>>()}),
        "fixture/read" => {
            let path = input["path"].as_str().unwrap();
            assert!(names().any(|name| name == path));
            json!({"path": path, "body": std::fs::read_to_string(root.join(path)).unwrap()})
        }
        _ => panic!("unexpected fixture operation {name}"),
    }
}

fn names() -> impl Iterator<Item = String> {
    (0..FILES).map(|index| format!("sample-{index:02}.txt"))
}

fn measure_native(root: &Path) -> (Value, usize, usize) {
    let list = host(root, "fixture/list", &Value::Null);
    let mut bytes = serde_json::to_vec(&json!({"ok": true, "output": &list}))
        .unwrap()
        .len();
    let mut calls = 1;
    let mut summary = Vec::new();
    for path in list["files"].as_array().unwrap() {
        let output = host(root, "fixture/read", &json!({"path": path}));
        bytes += serde_json::to_vec(&json!({"ok": true, "output": &output}))
            .unwrap()
            .len();
        summary
            .push(json!({"path": output["path"], "bytes": output["body"].as_str().unwrap().len()}));
        calls += 1;
    }
    (json!({"emitted": [summary]}), bytes, calls)
}

fn measure_composed(root: &Path, vm: &CodeModeRuntime) -> (Value, usize, usize) {
    let mut session = vm
        .start(
            SCRIPT.to_owned(),
            Arc::new(AtomicBool::new(false)),
            Instant::now() + Duration::from_secs(3),
        )
        .unwrap();
    let mut calls = 0;
    while let Some(request) = session.requests.blocking_recv() {
        match request.operation {
            HostOperation::Call {
                capability_id,
                input,
            } => {
                calls += 1;
                request
                    .reply
                    .unwrap()
                    .send(HostReply::Value(host(root, &capability_id, &input)))
                    .unwrap();
            }
            HostOperation::Emit { .. } => {}
            _ => panic!("unexpected discovery request"),
        }
    }
    let output = json!({"emitted": session.result.blocking_recv().unwrap().unwrap()});
    let bytes = serde_json::to_vec(&output).unwrap().len();
    (output, bytes, calls)
}

fn main() {
    let root = std::env::args_os().nth(1).expect("fixture directory");
    let root = Path::new(&root);
    std::fs::create_dir_all(root).unwrap();
    for (index, path) in names().enumerate() {
        std::fs::write(root.join(path), vec![b'A' + index as u8; BODY_BYTES]).unwrap();
    }
    let vm = CodeModeRuntime::new();
    let expected = json!({"emitted": [names().map(|path| json!({"path": path, "bytes": BODY_BYTES})).collect::<Vec<_>>()]});
    assert_eq!(measure_native(root).0, expected);
    assert_eq!(measure_composed(root, &vm).0, expected);
    println!("trial,path,local_us,tool_result_bytes,host_calls");
    for trial in 1..=7 {
        for native in if trial % 2 == 1 {
            [true, false]
        } else {
            [false, true]
        } {
            let start = Instant::now();
            let (output, bytes, calls) = if native {
                measure_native(root)
            } else {
                measure_composed(root, &vm)
            };
            let elapsed = start.elapsed().as_micros();
            assert_eq!(output, expected);
            assert_eq!(calls, FILES + 1);
            let path = if native { "native" } else { "composed" };
            println!("{trial},{path},{elapsed},{bytes},{calls}");
        }
    }
}
