//! Process and protocol adapters for approved native plugin hosts.

mod dsh;
pub(crate) mod dsh_agent;
mod pi;
mod process;

use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;
use tokio::io::AsyncWriteExt;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::time::Instant;
use tokio_stream::StreamExt;
use tokio_util::codec::{FramedRead, LinesCodec};

pub(crate) use dsh::DshMount;
pub(crate) use pi::PiMount;

const START_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_FRAME_BYTES: usize = 256 * 1024;

struct JsonLines {
    input: ChildStdin,
    output: FramedRead<ChildStdout, LinesCodec>,
}

impl JsonLines {
    fn new(input: ChildStdin, output: ChildStdout) -> Self {
        Self {
            input,
            output: FramedRead::new(output, LinesCodec::new_with_max_length(MAX_FRAME_BYTES)),
        }
    }

    async fn send(&mut self, frame: Value) -> Result<()> {
        let mut bytes = serde_json::to_vec(&frame)?;
        anyhow::ensure!(
            bytes.len() <= MAX_FRAME_BYTES,
            "native host request exceeds frame size limit"
        );
        bytes.push(b'\n');
        self.input
            .write_all(&bytes)
            .await
            .context("write native host frame")
    }

    async fn receive(&mut self) -> Result<Value> {
        let line = self
            .output
            .next()
            .await
            .context("native host closed stdout")??;
        serde_json::from_str(&line).context("invalid native host frame")
    }
}

fn startup_deadline() -> Instant {
    Instant::now() + START_TIMEOUT
}
