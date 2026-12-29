//! Static conformance fixture. Never launch programs or access the workspace.

use aleph_slot_api::sandbox::{
    AdapterFrame, Cleanup, CoreFrame, Manifest, RejectionCleanup, RejectionReason, Status, Stream,
    MAX_FRAME_BYTES,
};
use std::io::{self, BufRead, Read, Write};
use std::process::ExitCode;

const MANIFEST: &str = include_str!("../../../qa/sandbox/reference-adapter/manifest.json");
const EXECUTE: &str = include_str!("../../../qa/sandbox/reference-adapter/execute.json");

fn receive(input: &mut impl BufRead) -> io::Result<CoreFrame> {
    let mut line = Vec::new();
    input
        .take(MAX_FRAME_BYTES as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.pop() != Some(b'\n') {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&line)?)
}

fn send(output: &mut impl Write, frame: AdapterFrame) -> io::Result<()> {
    let mut line = serde_json::to_vec(&frame)?;
    if line.len() > MAX_FRAME_BYTES {
        return Err(io::ErrorKind::InvalidData.into());
    }
    line.push(b'\n');
    output.write_all(&line)?;
    output.flush()
}

fn run() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let manifest: Manifest = serde_json::from_str(MANIFEST)?;
    let CoreFrame::Hello { protocol, id } = receive(&mut input)? else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    if id != manifest.id || protocol != manifest.protocol {
        return Err(io::ErrorKind::InvalidData.into());
    }
    send(
        &mut output,
        AdapterFrame::Ready {
            id,
            protocol,
            modes: manifest.modes,
            policy_features: manifest.policy_features,
        },
    )?;

    let CoreFrame::Execute(request) = receive(&mut input)? else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let CoreFrame::Execute(mut fixture) = serde_json::from_str(EXECUTE)? else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    // Only the correlation ID varies between invocations of a vector.
    let execution_id = request.execution_id.clone();
    fixture.execution_id.clone_from(&execution_id);
    let wait = request.args == ["wait"];
    if wait {
        fixture.args = vec!["wait".into()];
    }
    if request != fixture {
        return send(
            &mut output,
            AdapterFrame::Rejected {
                execution_id,
                reason: RejectionReason::UnsupportedPolicy,
                cleanup: RejectionCleanup::NotStarted,
            },
        );
    }
    send(
        &mut output,
        AdapterFrame::Started {
            execution_id: execution_id.clone(),
        },
    )?;
    let status = if wait {
        if !matches!(receive(&mut input)?, CoreFrame::Cancel { execution_id: id } if id == execution_id)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Status::Cancelled {}
    } else {
        for (stream, bytes) in [(Stream::Stdout, "AP8="), (Stream::Stderr, "AQ==")] {
            send(
                &mut output,
                AdapterFrame::Output {
                    execution_id: execution_id.clone(),
                    stream,
                    bytes_base64: bytes.into(),
                },
            )?;
        }
        Status::Exited { exit_code: 0 }
    };
    send(
        &mut output,
        AdapterFrame::Finished {
            execution_id,
            status,
            cleanup: Cleanup::Confirmed,
            stdout_truncated_bytes: 0,
            stderr_truncated_bytes: 0,
            drain_incomplete: false,
        },
    )
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}
