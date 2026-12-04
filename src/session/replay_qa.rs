//! Process QA observations for the bounded recovery pilot.

use std::path::PathBuf;
use std::time::Duration;

pub(crate) async fn observe(phase: &str) {
    let Some(directory) = std::env::var_os("ALEPH_QA_REPLAY_DIR").map(PathBuf::from) else {
        return;
    };
    let mark = directory.join(format!("{phase}.{}", uuid::Uuid::new_v4()));
    if let Err(error) = tokio::fs::write(&mark, std::process::id().to_string()).await {
        tracing::warn!(path = %mark.display(), %error, "replay QA observation failed");
        return;
    }
    if std::env::var("ALEPH_QA_REPLAY_PAUSE").as_deref() == Ok(phase) {
        let release = directory.join(format!("release-{phase}"));
        while !tokio::fs::try_exists(&release).await.unwrap_or(false) {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
