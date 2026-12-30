//! Static peer for Core's process tests. No received program or path is used.
use std::{
    env, fs,
    io::{self, BufRead, Write},
    path::PathBuf,
    thread,
    time::Duration,
};

fn main() {
    if let Some(directory) = env::args_os().nth(1) {
        let directory = PathBuf::from(directory);
        fs::write(directory.join("holding-stdout"), "").unwrap();
        for _ in 0..1000 {
            if directory.join("release-stdout").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        return;
    }
    let root = env::current_dir().unwrap();
    assert_eq!(
        root.canonicalize().unwrap(),
        env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap()
    );
    for key in ["ALEPH_HOME", "HOME", "PATH", "USER", "ALEPH_SESSION_ID"] {
        assert!(env::var_os(key).is_none());
    }
    let control = fs::read_to_string("control").unwrap();
    let (case, directory) = control.split_once('\n').unwrap();
    #[cfg(unix)]
    if let Some(number) = case.strip_prefix("fd-") {
        extern "C" {
            fn fcntl(fd: i32, cmd: i32, ...) -> i32;
        }
        // F_GETFD is 1 on Darwin and Linux. The test descriptor must be gone.
        assert_eq!(unsafe { fcntl(number.parse().unwrap(), 1) }, -1);
    }
    let directory = PathBuf::from(directory);
    fs::write(directory.join("pid"), std::process::id().to_string()).unwrap();
    let mut input = io::stdin().lock();
    let receive = |stream: &mut io::StdinLock<'_>| stream.lines().next().unwrap().unwrap();
    assert_eq!(
        receive(&mut input),
        r#"{"type":"hello","protocol":"aleph.sandbox.v1","id":"demo"}"#
    );
    let stall = || thread::sleep(Duration::from_secs(30));
    if case == "handshake" {
        return stall();
    }
    if case == "before-send" {
        fs::write(directory.join("hello"), "").unwrap();
        while !directory.join("continue").exists() {
            thread::sleep(Duration::from_millis(10));
        }
    }
    let manifest = fs::read_to_string("adapter.json").unwrap();
    let ready = manifest.replace("\"entry\":\"program.exe\"", "\"type\":\"ready\"");
    println!(
        "{}",
        if case == "mismatch" {
            ready.replace(",\"environment\"", "")
        } else {
            ready
        }
    );
    if case == "before-send" {
        io::stdout().flush().unwrap();
        fs::write(directory.join("ready"), "").unwrap();
    }
    if case == "pause-after-prefix" {
        io::stdout().flush().unwrap();
        assert!(!input.fill_buf().unwrap().is_empty());
        fs::write(directory.join("prefix"), "").unwrap();
        return stall();
    }
    let execution = receive(&mut input);
    fs::write(directory.join("request"), &execution).unwrap();
    let id = execution
        .split_once("\"execution_id\":\"")
        .unwrap()
        .1
        .split('"')
        .next()
        .unwrap();
    if case == "reject" {
        println!(
            r#"{{"type":"rejected","execution_id":"{id}","reason":"unsupported_policy","cleanup":"not_started"}}"#
        );
        return;
    }
    if case == "exit-with-open-pipe" {
        while !directory.join("exit-now").exists() {
            thread::sleep(Duration::from_millis(10));
        }
        // The fixed helper inherits stdout and deliberately outlives this peer.
        let _holder = std::process::Command::new(env::current_exe().unwrap())
            .arg(&directory)
            .stdin(std::process::Stdio::null())
            .spawn()
            .unwrap();
        while !directory.join("holding-stdout").exists() {
            thread::sleep(Duration::from_millis(10));
        }
        std::process::exit(17);
    }
    if case == "disconnect" {
        return;
    }
    if case == "oversize" {
        io::stdout()
            .write_all(&vec![b'x'; 1024 * 1024 + 1])
            .unwrap();
        io::stdout().flush().unwrap();
        return stall();
    }
    let started = format!(r#"{{"type":"started","execution_id":"{id}"}}"#);
    let output = |stream, data: &str| {
        println!(
            r#"{{"type":"output","execution_id":"{id}","stream":"{stream}","bytes_base64":"{data}"}}"#
        )
    };
    if case == "order" {
        output("stdout", "YQ==");
    }
    if case == "wrong" {
        println!("{}", started.replace(id, "other"));
    }
    println!("{started}");
    if case == "chunk" {
        output("stdout", &"YWFh".repeat(21846));
    }
    let mut status = r#"{"type":"exited","exit_code":0}"#;
    if case == "nonzero" {
        status = r#"{"type":"exited","exit_code":23}"#;
    }
    if matches!(case, "wait" | "ignore") {
        assert_eq!(
            receive(&mut input),
            format!(r#"{{"type":"cancel","execution_id":"{id}"}}"#)
        );
        fs::write(directory.join("cancelled"), id).unwrap();
        if case == "ignore" {
            return stall();
        }
        status = r#"{"type":"cancelled"}"#;
    } else {
        for _ in 0..128 {
            output("stdout", "YWJjZGVm");
        }
        output("stderr", "AP8=");
    }
    let cleanup = if case == "unconfirmed" {
        "unconfirmed"
    } else {
        "confirmed"
    };
    let end = format!(
        r#"{{"type":"finished","execution_id":"{id}","status":{status},"cleanup":"{cleanup}","stdout_truncated_bytes":2,"stderr_truncated_bytes":0,"drain_incomplete":false}}"#
    );
    println!("{end}");
    if case == "duplicate" {
        println!("{end}");
    }
    if case == "trailing" {
        print!("x");
    }
    if case == "hang" {
        stall();
    }
}
