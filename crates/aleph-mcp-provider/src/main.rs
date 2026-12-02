fn main() -> std::process::ExitCode {
    #[cfg(target_os = "linux")]
    if let Some(success) = aleph_mcp_provider::run_stdio_supervisor() {
        return if success {
            std::process::ExitCode::SUCCESS
        } else {
            std::process::ExitCode::FAILURE
        };
    }
    serve()
}

#[tokio::main]
async fn serve() -> std::process::ExitCode {
    match aleph_mcp_provider::serve(tokio::io::stdin(), tokio::io::stdout()).await {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}
