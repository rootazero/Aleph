use std::io;

use serde::Serialize;
use tokio::io::AsyncWrite;
use tokio::sync::mpsc;

use crate::{write_frame, QUEUE_FRAMES};

pub struct Outbound<T> {
    pub control: mpsc::Sender<T>,
    pub data: mpsc::Sender<T>,
}

impl<T> Clone for Outbound<T> {
    fn clone(&self) -> Self {
        Self {
            control: self.control.clone(),
            data: self.data.clone(),
        }
    }
}

pub struct Frames<T> {
    control: mpsc::Receiver<T>,
    data: mpsc::Receiver<T>,
}

pub fn outbound<T>() -> (Outbound<T>, Frames<T>) {
    let (control, control_rx) = mpsc::channel(QUEUE_FRAMES);
    let (data, data_rx) = mpsc::channel(QUEUE_FRAMES);
    (
        Outbound { control, data },
        Frames {
            control: control_rx,
            data: data_rx,
        },
    )
}

impl<T: Serialize> Frames<T> {
    pub async fn write_to<W: AsyncWrite + Unpin>(mut self, mut writer: W) -> io::Result<()> {
        loop {
            tokio::select! {
                biased;
                Some(frame) = self.control.recv() => write_frame(&mut writer, &frame).await?,
                Some(frame) = self.data.recv() => self.write_data(&mut writer, frame).await?,
                else => return Ok(()),
            }
        }
    }

    async fn write_data<W: AsyncWrite + Unpin>(
        &mut self,
        writer: &mut W,
        frame: T,
    ) -> io::Result<()> {
        // Control may arrive after select polls it but before data is received.
        // A control frame enqueued before this data frame must be written first.
        // Only drain the current batch so new control cannot hold this data indefinitely.
        for _ in 0..self.control.len() {
            let Ok(control) = self.control.try_recv() else {
                break;
            };
            write_frame(writer, &control).await?;
        }
        write_frame(writer, &frame).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{read_frame, Completion, ExecutionId, SandboxEvent};

    #[tokio::test]
    async fn managed_reap_precedes_finished_when_control_arrives_during_data_selection() {
        let (out, mut frames) = outbound();
        let id = ExecutionId {
            generation: 1,
            sequence: 1,
        };
        assert!(matches!(
            frames.control.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        // Both events arrive after the writer's initial control poll. Model
        // select returning the data frame without polling control again.
        out.control
            .send(SandboxEvent::ManagedReaped {
                id,
                exit_code: Some(7),
            })
            .await
            .unwrap();
        out.data
            .send(SandboxEvent::Finished {
                id,
                completion: Completion {
                    spawned: true,
                    reaped: true,
                    exit_code: Some(7),
                    ..Default::default()
                },
            })
            .await
            .unwrap();
        let selected = frames.data.recv().await.unwrap();
        let (mut writer, mut reader) = tokio::io::duplex(1024);
        frames.write_data(&mut writer, selected).await.unwrap();
        assert!(matches!(read_frame(&mut reader).await.unwrap(),
            Some(SandboxEvent::ManagedReaped { id: reported, exit_code: Some(7) }) if reported == id));
        assert!(matches!(read_frame(&mut reader).await.unwrap(),
            Some(SandboxEvent::Finished { id: reported, completion }) if reported == id && completion.reaped));
    }
}
