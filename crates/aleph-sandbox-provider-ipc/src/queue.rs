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
            let next = tokio::select! {
                biased;
                Some(frame) = self.control.recv() => frame,
                Some(frame) = self.data.recv() => frame,
                else => return Ok(()),
            };
            write_frame(&mut writer, &next).await?;
        }
    }
}
