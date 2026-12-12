#[tokio::main(flavor = "current_thread")]
async fn main() {
    coordination_probe::run().await;
}
