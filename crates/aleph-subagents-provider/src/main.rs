use std::io;
use std::time::Duration;

#[tokio::main(flavor = "current_thread")]
async fn main() -> io::Result<()> {
    aleph_subagents_provider::serve(
        tokio::io::stdin(),
        tokio::io::stdout(),
        Duration::from_secs(10),
    )
    .await
}
