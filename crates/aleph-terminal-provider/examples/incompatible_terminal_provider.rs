//! QA companion that answers a valid Hello with an incompatible protocol.

use aleph_protocol::terminal_provider::{HostFrame, ProviderFrame, ProviderOperation};
use aleph_terminal_provider_ipc::{read_frame, write_frame};
use tokio::io::AsyncWriteExt;

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = tokio::io::stdin();
    let mut output = tokio::io::stdout();
    let Some(HostFrame::Hello {
        protocol,
        generation,
        nonce,
    }) = read_frame(&mut input).await?
    else {
        return Ok(());
    };
    let revision = std::env::current_exe()?
        .parent()
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .ok_or("fixture executable must have a revision directory")?
        .to_owned();
    if revision == "qa-pending" {
        if read_frame::<HostFrame>(&mut input).await?.is_some() {
            return Err("private candidate received a frame beyond Hello".into());
        }
        return Ok(());
    }
    if revision == "qa-rollback" {
        let release = std::env::current_exe()?
            .ancestors()
            .nth(4)
            .ok_or("fixture must be under the staged installation root")?
            .join("qa-release-rejected-hello");
        while !release.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    write_frame(
        &mut output,
        &ProviderFrame::Hello {
            protocol: protocol.wrapping_add(1),
            generation,
            nonce,
            revision,
            operations: vec![
                ProviderOperation::Spawn,
                ProviderOperation::Input,
                ProviderOperation::Resize,
                ProviderOperation::Snapshot,
                ProviderOperation::History,
                ProviderOperation::Close,
            ],
        },
    )
    .await?;
    output.flush().await?;
    let _ = read_frame::<HostFrame>(&mut input).await?;
    Ok(())
}
