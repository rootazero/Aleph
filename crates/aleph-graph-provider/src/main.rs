use std::io;
use std::io::Write;
use std::process::ExitCode;

use aleph_graph_provider_ipc::{
    encode_frame, read_frame, RecomputeResponse, Request, Response, REQUEST_LIMIT, RESPONSE_LIMIT,
};

mod graph;

fn serve() -> io::Result<()> {
    let reply = match read_frame(io::stdin().lock(), REQUEST_LIMIT)? {
        Request::Handshake => Response::Handshake,
        Request::Recompute(request) => {
            request.validate()?;
            let derived = graph::recompute(&request);
            Response::Recomputed(RecomputeResponse {
                identity: request.identity,
                derived,
            })
        }
    };
    io::stdout()
        .lock()
        .write_all(&encode_frame(reply, RESPONSE_LIMIT)?)
}

fn main() -> ExitCode {
    match serve() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("graph provider: {error}");
            ExitCode::FAILURE
        }
    }
}
