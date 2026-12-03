use std::io::{self, BufReader, BufWriter};
use std::process::ExitCode;

use aleph_skills_provider::Catalog;
use aleph_skills_provider_ipc::{
    read_frame, write_frame, ProviderReply, ProviderRequest, WireError, PROTOCOL_VERSION,
    PROVIDER_ID,
};

fn serve(mut input: impl io::BufRead, mut output: impl io::Write) -> Result<(), WireError> {
    let Some(hello) = read_frame::<_, ProviderRequest>(&mut input)? else {
        return Ok(());
    };
    if hello
        != (ProviderRequest::Hello {
            protocol_version: PROTOCOL_VERSION,
        })
    {
        write_frame(
            &mut output,
            &ProviderReply::Error(WireError::ProtocolVersion),
        )?;
        return Err(WireError::ProtocolVersion);
    }
    write_frame(
        &mut output,
        &ProviderReply::Hello {
            protocol_version: PROTOCOL_VERSION,
            provider: PROVIDER_ID.into(),
        },
    )?;
    let mut catalog = Catalog::default();
    while let Some(request) = read_frame(&mut input)? {
        let reply = match request {
            ProviderRequest::Hello { .. } => Err(WireError::ProtocolVersion),
            ProviderRequest::Catalog { key, roots } => {
                catalog.observe(key, &roots).map(ProviderReply::Catalog)
            }
            ProviderRequest::Read { ticket } => catalog
                .read(&ticket)
                .map(|document| ProviderReply::Read(Box::new(document))),
            ProviderRequest::ReadResource {
                ticket,
                relative_path,
            } => catalog
                .read_resource(&ticket, &relative_path)
                .map(|content| ProviderReply::Resource {
                    ticket,
                    relative_path,
                    content,
                }),
            ProviderRequest::Shutdown => {
                write_frame(&mut output, &ProviderReply::Shutdown)?;
                return Ok(());
            }
        };
        match write_frame(&mut output, &reply.unwrap_or_else(ProviderReply::Error)) {
            Err(WireError::FrameTooLarge) => {
                write_frame(&mut output, &ProviderReply::Error(WireError::Capacity))?
            }
            response => response?,
        }
    }
    Ok(())
}

fn main() -> ExitCode {
    match serve(
        BufReader::new(io::stdin().lock()),
        BufWriter::new(io::stdout().lock()),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{PROVIDER_ID}: {error}");
            ExitCode::FAILURE
        }
    }
}
