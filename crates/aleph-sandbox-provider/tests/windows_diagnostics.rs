#![cfg(windows)]

use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Output, Stdio},
    time::{Duration, Instant},
};
use tokio::{process::Command, time::timeout};

fn exit_status(code: i32) -> (i32, String) {
    (code, format!("0x{:08X}", code as u32))
}

fn powershell() -> PathBuf {
    PathBuf::from(std::env::var_os("ProgramFiles").unwrap()).join("PowerShell/7/pwsh.exe")
}

async fn capture(mut command: Command, phase: &str) -> Output {
    let start = Instant::now();
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap_or_else(|error| {
            println!(
                "native {}",
                json!({
                    "phase": phase, "stage": "spawn", "os_error": error.raw_os_error(),
                    "elapsed_ms": start.elapsed().as_millis()
                })
            );
            panic!("{phase} spawn failed")
        });
    // wait_with_output closes stdin and drains both streams to EOF without a byte limit.
    let output = match timeout(Duration::from_secs(30), child.wait_with_output()).await {
        Ok(Ok(output)) => output,
        result => {
            let (stage, error) = match result {
                Ok(Err(e)) => ("wait", e.raw_os_error()),
                _ => ("timeout", None),
            };
            println!(
                "native {}",
                json!({"phase":phase,"stage":stage,"os_error":error,"elapsed_ms":start.elapsed().as_millis()})
            );
            panic!("{phase} {stage} failed")
        }
    };
    let (code, hex) = exit_status(output.status.code().unwrap());
    println!(
        "native {}",
        json!({"phase":phase,"stage":"exit","code":code,"hex":hex,
        "stdout_bytes":output.stdout.len(),"stderr_bytes":output.stderr.len(),
        "truncated":false,"eof":true,"elapsed_ms":start.elapsed().as_millis()})
    );
    output
}

#[tokio::test]
async fn empty_output_keeps_status() {
    let mut command = Command::new(powershell());
    command.args(["-NoProfile", "-NonInteractive", "-Command", "exit 37"]);
    let output = capture(command, "empty").await;
    assert!(output.stdout.is_empty() && output.stderr.is_empty());
    assert_eq!(
        exit_status(output.status.code().unwrap()),
        (37, "0x00000025".into())
    );
    assert_eq!(exit_status(-1073741502), (-1073741502, "0xC0000142".into()));
}

fn probe(home: &Path, isolated: bool) -> Command {
    probe_with_capabilities(home, isolated, &[])
}

fn probe_with_capabilities(home: &Path, isolated: bool, capabilities: &[&str]) -> Command {
    let cwd = home.join("private cwd");
    let local = home.join("AppData/Local");
    let roaming = home.join("AppData/Roaming");
    for path in [&cwd, &local, &roaming] {
        fs::create_dir_all(path).unwrap();
    }
    let root = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    let mut command = if isolated {
        let policy = json!({"require_restricted_token":true,"use_app_container":true,
            "require_app_container":true,"app_container_capabilities":capabilities,
            "workspace_path":cwd,"deny_read_globs":[]});
        let mut init = Command::new(env!("CARGO_BIN_EXE_aleph-sandbox-provider"));
        init.args([
            "sandbox-init-windows",
            "--policy",
            &policy.to_string(),
            "--",
        ])
        .arg(powershell());
        init
    } else {
        Command::new(powershell())
    };
    command
        .current_dir(&cwd)
        .env_clear()
        .env("SYSTEMROOT", &root)
        .env("WINDIR", &root)
        .env("USERPROFILE", home)
        .env("LOCALAPPDATA", local)
        .env("APPDATA", roaming)
        .env("TEMP", home)
        .env("TMP", home)
        .args(["-NoProfile", "-NonInteractive", "-Command"]);
    command
}

#[tokio::test]
async fn app_container_capability_launch_returns_child_status_and_cleans_temp() {
    let home = tempfile::tempdir().unwrap();
    let mut command = probe_with_capabilities(
        home.path(),
        true,
        &["internetClient", "privateNetworkClientServer"],
    );
    command.arg("Write-Output $env:TEMP; exit 37");
    let output = capture(command, "network_capabilities").await;
    assert_eq!(output.status.code(), Some(37), "{output:?}");
    let temp = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    assert!(temp.starts_with(home.path()) && !temp.exists(), "{temp:?}");
}

#[tokio::test]
async fn powershell_host_and_private_environment() {
    let home = tempfile::tempdir().unwrap();
    let cwd = home.path().join("private cwd");
    fs::create_dir(&cwd).unwrap();
    fs::write(cwd.join("relative.txt"), "fixture").unwrap();
    let mut version = None;
    for isolated in [false, true] {
        let mut command = probe(home.path(), isolated);
        // Observe the initial location before applying the token-shell drive mapping in src/utils/shell.rs.
        command.arg(r#"
            $ExecutionContext.SessionState.LanguageMode
            $PSVersionTable.PSVersion.ToString()
            [Environment]::Is64BitProcess
            $env:SystemRoot
            [Environment]::CurrentDirectory
            [Console]::IsInputRedirected
            [Console]::IsOutputRedirected
            [Console]::IsErrorRedirected
            $env:TEMP
            $env:TMP
            Test-Path -LiteralPath $env:TEMP -PathType Container
            Test-Path -LiteralPath $env:TMP -PathType Container
            Test-Path -LiteralPath ./relative.txt -PathType Leaf -ErrorAction SilentlyContinue
            if ($PWD.ProviderPath -cne [Environment]::CurrentDirectory) {
                $null = New-PSDrive -Name Aleph -PSProvider FileSystem -Root ([Environment]::CurrentDirectory) -ErrorAction Stop
                Set-Location -LiteralPath 'Aleph:/' -ErrorAction Stop
            }
            Get-Content -LiteralPath ./relative.txt -ErrorAction Stop
        "#);
        let phase = if isolated { "isolated" } else { "host" };
        let output = capture(command, phase).await;
        assert!(output.status.success(), "{phase}");
        let text = String::from_utf8(output.stdout).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 14);
        assert_eq!(
            lines[0],
            if isolated {
                "ConstrainedLanguage"
            } else {
                "FullLanguage"
            }
        );
        assert_eq!(version.get_or_insert_with(|| lines[1].to_owned()), lines[1]);
        assert_eq!(lines[2], "True");
        assert!(Path::new(lines[3]) == Path::new(&std::env::var_os("SystemRoot").unwrap()));
        assert!(Path::new(lines[4]) == cwd);
        assert_eq!(&lines[5..8], &["True", "True", "True"]);
        assert_eq!(&lines[10..12], &["True", "True"]);
        assert!(matches!(lines[12], "True" | "False"));
        assert_eq!(lines[13], "fixture");
        for dir in &lines[8..10] {
            let path = Path::new(dir);
            if isolated {
                assert!(path.starts_with(home.path()) && !path.try_exists().unwrap());
            } else {
                assert!(path == home.path() && path.is_dir());
            }
        }
        println!(
            "native {}",
            json!({
                "phase": phase, "stage": "cleanup", "private_dirs_removed": isolated,
                "language": lines[0], "version": lines[1], "bits": 64,
                "relative_before": lines[12] == "True", "relative_after": true
            })
        );
    }
    home.close().unwrap();
}

#[tokio::test]
async fn concurrent_denial_and_abrupt_exit_release_private_directories() {
    let denied = tempfile::tempdir().unwrap();
    let abrupt = tempfile::tempdir().unwrap();
    let mut write = probe(denied.path(), true);
    write.arg(r#"
        $env:TEMP
        try {
            Set-Content -LiteralPath ([Environment]::CurrentDirectory + "\..\outside.txt") -Value forbidden -ErrorAction Stop
            exit 1
        } catch [System.UnauthorizedAccessException] { exit 0 }
        exit 2
    "#);
    let mut stop = probe(abrupt.path(), true);
    stop.arg("$env:TEMP; Stop-Process -Id $PID -Force -ErrorAction Stop; exit 0");
    let (write, stop) = tokio::join!(capture(write, "denied"), capture(stop, "abrupt"));
    assert!(write.status.success());
    assert!(!denied.path().join("outside.txt").try_exists().unwrap());
    assert_eq!(stop.status.code(), Some(-1));
    for (home, output) in [(denied, write), (abrupt, stop)] {
        let text = String::from_utf8(output.stdout).unwrap();
        let temp = Path::new(text.trim());
        assert!(temp.starts_with(home.path()) && !temp.try_exists().unwrap());
        home.close().unwrap();
    }
}
