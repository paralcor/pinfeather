mod mcp;
mod preview;
mod stdio;

use preview::{Credential, Query};
use std::{
    env,
    io::{self, Write},
    process::ExitCode,
};

const USAGE: &str = "Usage: pinfeather-cli list | read <id> | markdown <id> | mcp";
const AUTH: &str = "Missing or invalid PINFEATHER_TOKEN. Share a collection in Pinfeather first.";

fn main() -> ExitCode {
    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ExitCode::FAILURE;
    };
    let result = runtime.block_on(run());
    // A blocked Tokio stdio worker cannot be cancelled on Windows. Bound the
    // wait here, since this dedicated CLI process exits immediately afterwards.
    runtime.shutdown_timeout(std::time::Duration::from_millis(250));
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            let _ = writeln!(io::stderr().lock(), "{message}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), &'static str> {
    let args = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| USAGE))
        .collect::<Result<Vec<_>, _>>()?;
    let query = match args.as_slice() {
        [op] if op == "mcp" => None,
        [op] if op == "list" => Some(Query::List),
        [op, id] if op == "read" => Some(Query::Read(preview::parse_id(id).ok_or(USAGE)?)),
        [op, id] if op == "markdown" => Some(Query::Markdown(preview::parse_id(id).ok_or(USAGE)?)),
        _ => return Err(USAGE),
    };
    let credential =
        Credential::parse(env::var("PINFEATHER_TOKEN").map_err(|_| AUTH)?).ok_or(AUTH)?;
    match query {
        Some(query) => {
            let body = credential.request(query).await?;
            writeln!(io::stdout().lock(), "{body}").map_err(|_| "Failed to write the result.")
        }
        None => mcp::serve(credential).await,
    }
}
