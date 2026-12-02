#[tokio::main]
async fn main() -> std::process::ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    if std::env::args_os().skip(1).collect::<Vec<_>>() != ["--stdio"] {
        eprintln!("usage: aleph-browser-provider --stdio");
        return std::process::ExitCode::FAILURE;
    }
    match aleph_browser_provider::serve(tokio::io::stdin(), tokio::io::stdout()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            tracing::error!(%error, "Browser provider connection ended");
            std::process::ExitCode::FAILURE
        }
    }
}
