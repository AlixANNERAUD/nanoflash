//! The run on the server: its address, its creation result and the follow of its output.

use super::client::{Method, Request, Response};
use super::{
    Fault, MAXIMUM_BODY, NDJSON, Printer, Services, Streamed, connection_fault, http_fault, stream,
};
use serde_json::Value;
use std::io::{BufReader, Read};
use std::time::Duration;

/// The address of a run: the address of the server and the identifier that the server gave.
pub struct RunAddress {
    /// The address of the server, without a slash at its end.
    pub base: String,
    /// The identifier of the run, as the server wrote it. It has passed `is_identifier`.
    pub identifier: String,
}

impl RunAddress {
    /// The address of the output of the run, from the record with the index `from`.
    pub fn output_url(&self, from: u64, follow: bool) -> String {
        format!("{}/output?from={from}&follow={follow}", self.run_url())
    }

    /// The address of the run.
    pub fn run_url(&self) -> String {
        format!("{}/runs/{}", self.base, self.identifier)
    }
}

/// The longest identifier that the command accepts. A UUID has 36 characters.
const MAXIMUM_IDENTIFIER: usize = 64;

/// Whether `text` can be a path segment that the server wrote: letters, digits and `-`. The text
/// goes in the address of every later request, so it must not hold a `/`, a `?` or a `#`.
fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= MAXIMUM_IDENTIFIER
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

/// The run that a response with the status 201 describes.
pub fn created(response: Response, base: &str) -> Result<RunAddress, Fault> {
    let mut bytes = Vec::new();
    response
        .body
        .take(MAXIMUM_BODY)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            Fault::device(format!(
                "cannot read the run that the server created: {error}"
            ))
        })?;
    let run: Value = serde_json::from_slice(&bytes).map_err(|error| {
        Fault::device(format!(
            "the run that the server created cannot be read: {error}"
        ))
    })?;
    let identifier = run
        .get("identifier")
        .and_then(Value::as_str)
        .filter(|identifier| is_identifier(identifier))
        .ok_or_else(|| {
            Fault::device(
                "the run that the server created has no identifier that the command can use",
            )
        })?;
    Ok(RunAddress {
        base: base.to_string(),
        identifier: identifier.to_string(),
    })
}

/// Follows the output of `run` and returns the exit code of the run.
pub fn follow(
    run: &RunAddress,
    token: &str,
    limit: Duration,
    services: &mut Services<'_>,
    printer: &mut Printer<'_>,
) -> Result<u8, Fault> {
    let url = run.output_url(0, true);
    let response = (services.send)(&Request {
        method: Method::Get,
        url: &url,
        token,
        body: None,
        accept: NDJSON,
        limit,
    })
    .map_err(|message| connection_fault(&run.base, &message))?;
    if response.status != 200 {
        return Err(http_fault(response));
    }
    let mut received = 0;
    match stream(BufReader::new(response.body), printer, &mut received)? {
        Streamed::Result(code) => Ok(code),
        Streamed::Cut(reason) => Err(Fault::device(reason)),
    }
}
