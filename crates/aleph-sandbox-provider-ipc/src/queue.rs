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
    selected: Option<(T, usize)>,
}

pub fn outbound<T>() -> (Outbound<T>, Frames<T>) {
    let (control, control_rx) = mpsc::channel(QUEUE_FRAMES);
    let (data, data_rx) = mpsc::channel(QUEUE_FRAMES);
    (
        Outbound { control, data },
        Frames {
            control: control_rx,
            data: data_rx,
            selected: None,
        },
    )
}

impl<T> Frames<T> {
    /// Control can arrive while selecting data. Drain just that batch to prevent starvation.
    fn select_data(&mut self, frame: T) {
        self.selected = Some((frame, self.control.len()));
    }

    pub async fn receive(&mut self) -> Option<T> {
        loop {
            if let Some((frame, remaining)) = self.selected.take() {
                if remaining != 0 {
                    if let Ok(control) = self.control.try_recv() {
                        self.selected = Some((frame, remaining - 1));
                        return Some(control);
                    }
                }
                return Some(frame);
            }
            tokio::select! {
                biased;
                Some(frame) = self.control.recv() => return Some(frame),
                Some(frame) = self.data.recv() => self.select_data(frame),
                else => return None,
            }
        }
    }
}

impl<T: Serialize> Frames<T> {
    pub async fn write_to<W: AsyncWrite + Unpin>(mut self, mut writer: W) -> io::Result<()> {
        while let Some(frame) = self.receive().await {
            write_frame(&mut writer, &frame).await?;
        }
        Ok(())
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
        frames.select_data(selected);
        drop(out);
        frames.write_to(&mut writer).await.unwrap();
        assert!(matches!(read_frame(&mut reader).await.unwrap(),
            Some(SandboxEvent::ManagedReaped { id: reported, exit_code: Some(7) }) if reported == id));
        assert!(matches!(read_frame(&mut reader).await.unwrap(),
            Some(SandboxEvent::Finished { id: reported, completion }) if reported == id && completion.reaped));
    }
}
