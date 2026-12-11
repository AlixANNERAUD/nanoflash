//! The runs: the list, the resource of one run, its output and its cancellation.

use super::caller::Caller;
use super::extract::{Query, RunIdentifier};
use super::targets::single;
use crate::job;
use crate::output::{self, KEEP_ALIVE};
use crate::problem::{Problem, ProblemDetail, ProblemType};
use crate::run::{InputFailure, Run, RunState, RunView, Stop, StopRequest};
use crate::state::State as ServerState;
use crate::worker::finish_unstarted;
use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::Response;
use http_body_util::{BodyExt, LengthLimitError, Limited};
use jiff::Timestamp;
use serde::Deserialize;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

/// The most bytes of one input request.
pub const INPUT_LIMIT: usize = 65536;

/// When the client can send the rest of an input that the command did not take.
const INPUT_RETRY: Duration = Duration::from_secs(1);

/// The query of `GET /runs`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunsQuery {
    /// Keep the runs of the target with this name.
    target: Option<String>,
}

/// The query of `GET /runs/{identifier}/output`. The values are text, as in the query of a new
/// run, so that an empty value and a value that is given twice are refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputQuery {
    /// The index of the first record to send. The default is 0.
    #[serde(default)]
    from: Vec<String>,
    /// Wait for new records until the run is finished. The default is `false`.
    #[serde(default)]
    follow: Vec<String>,
}

impl OutputQuery {
    /// The index of the first record, and whether to follow the run, or the reason why the query
    /// is not valid.
    fn check(self) -> Result<(u64, bool), Problem> {
        let invalid = |message: String| Problem::new(ProblemType::BadParameter, message);
        let from = match single("from", self.from)? {
            Some(text) => text
                .parse::<u64>()
                .map_err(|_| invalid(format!("from: \"{text}\" is not a number of records")))?,
            None => 0,
        };
        let follow = match single("follow", self.follow)?.as_deref() {
            Some("true") => true,
            Some("false") | None => false,
            Some(text) => {
                return Err(invalid(format!("follow: \"{text}\" is not true or false")));
            }
        };
        Ok((from, follow))
    }
}

/// A time as the interface writes it: RFC 3339, UTC, with milliseconds.
fn format_time(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The run as the interface shows it.
pub fn view(state: &ServerState, run: &Run) -> RunView {
    let snapshot = run.snapshot();
    // After the snapshot: a finished run has all its records.
    let records = run.progress().borrow().records;
    let queue_position = if snapshot.state == RunState::Queued {
        state
            .targets
            .get(run.target)
            .and_then(|queue| queue.position(run.identifier))
    } else {
        None
    };
    RunView {
        identifier: run.identifier,
        target: state
            .configuration
            .targets
            .get(run.target)
            .map(|target| target.name.clone())
            .unwrap_or_default(),
        client: run.client.clone(),
        state: snapshot.state,
        queue_position,
        created_at: format_time(run.created_at),
        started_at: snapshot.started_at.map(format_time),
        finished_at: snapshot.finished_at.map(format_time),
        records,
        exit_code: snapshot.outcome.and_then(|outcome| outcome.exit_code),
        stopped_by: snapshot.outcome.and_then(|outcome| outcome.stop),
        until: run.parameters.until.clone(),
        fail_on: run.parameters.fail_on.clone(),
        timeout: job::format_timeout(run.parameters.timeout),
        raw: run.parameters.raw,
    }
}

/// The run `identifier` when it exists and the client may use its target. The answer is the same
/// when the run does not exist, so that it never tells a client about the runs of other targets.
pub fn run_of(state: &ServerState, caller: &Caller, identifier: &str) -> Result<Arc<Run>, Problem> {
    let not_found = || {
        Problem::new(
            ProblemType::RunNotFound,
            format!("no run has the identifier \"{identifier}\""),
        )
    };
    // One run has one address: `parse_str` also reads the forms without hyphens, with braces, and
    // with the prefix `urn:uuid:`, and it reads capital letters.
    let run = Uuid::parse_str(identifier)
        .ok()
        .filter(|parsed| parsed.hyphenated().to_string() == identifier)
        .and_then(|identifier| state.store.get(identifier))
        .ok_or_else(not_found)?;
    if caller.may_use(state, run.target) {
        Ok(run)
    } else {
        Err(not_found())
    }
}

/// `GET /runs/{identifier}/output`: the records of the run from the record `from`. With `follow`,
/// the response stays open until the run is finished.
///
/// A client that leaves does not change the run: the response reads the output file only.
#[utoipa::path(
    get,
    path = "/runs/{identifier}/output",
    operation_id = "readOutput",
    summary = "Read the output of a run",
    description = "The body holds the records of the run from the record `from`, one JSON object on each line: the records of `nanoflash run --json`, the notes `server-log` and the last record `server-result`. With `follow=true`, the response stays open until the run is finished, also for a queued run. A followed response gets an empty line after 15 seconds without a record. An empty line is not a record: skip it. To resume after a cut, count the complete lines that are not empty and ask again with `from` set to the count.",
    params(
        ("identifier" = String, Path, description = "The identifier of the run, in lower-case hyphenated form."),
        ("from" = Option<u64>, Query, minimum = 0, description = "The index of the first record to send. The default is 0. A value above the number of records is a problem."),
        ("follow" = Option<bool>, Query, description = "`true`: wait for new records until the run is finished. The default is `false`: send the records that exist now."),
    ),
    responses(
        (status = 200, description = "The records, as `application/x-ndjson`. Each line is a `StreamLine`.", headers(("Cache-Control" = String, description = "`no-store`"), ("X-Accel-Buffering" = String, description = "`no`: a proxy of the nginx family passes each line at once."))),
        (status = 400, description = "Problem `bad-parameter`: a parameter is not valid, or `from` is more than the number of records.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
        (status = 404, description = "Problem `run-not-found`: no run has this identifier, the run expired, or the client cannot use the target of the run.", body = ProblemDetail, content_type = "application/problem+json"),
    ),
)]
pub async fn output(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    RunIdentifier(identifier): RunIdentifier,
    Query(query): Query<OutputQuery>,
) -> Result<Response, Problem> {
    // The query comes first, as before: a bad query is `400` for every run.
    let (from, follow) = query.check()?;
    let run = run_of(&state, &caller, &identifier)?;
    let records = run.progress().borrow().records;
    if from > records {
        return Err(Problem::new(
            ProblemType::BadParameter,
            format!("from: the value {from} is more than the {records} records of the run"),
        ));
    }
    let stream = output::follow(run, from, follow, KEEP_ALIVE);
    let mut response = Response::new(Body::from_stream(stream));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // nginx passes each line on at once, instead of holding the response in its buffer.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response)
}

/// `GET /runs`: the runs of the targets that the client may use, the newest first. The query
/// `target` keeps the runs of one target. A target that does not exist, and a target that the
/// client may not use, have no runs in the answer: a filter never tells whether a target exists.
#[utoipa::path(
    get,
    path = "/runs",
    operation_id = "listRuns",
    summary = "List the runs of the client",
    description = "The answer holds the runs of the targets that the client may use, newest first by identifier. When two uploads overlap, this order can differ from the order of `created-at`.",
    params(("target" = Option<String>, Query, description = "Keep the runs of the target with this name. A name that no target has, or that the client cannot use, gives an empty list.")),
    responses(
        (status = 200, description = "The runs.", body = Vec<RunView>),
        (status = 400, description = "Problem `bad-parameter`: a parameter is not valid.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
    ),
)]
pub async fn list(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    Query(query): Query<RunsQuery>,
) -> Json<Vec<RunView>> {
    let wanted = query.target.map(|name| {
        state
            .configuration
            .targets
            .iter()
            .position(|target| target.name == name)
    });
    let runs = state
        .store
        .list()
        .into_iter()
        .filter(|run| caller.may_use(&state, run.target))
        .filter(|run| wanted.is_none_or(|index| index == Some(run.target)))
        .map(|run| view(&state, &run))
        .collect();
    Json(runs)
}

/// `GET /runs/{identifier}`: the run.
#[utoipa::path(
    get,
    path = "/runs/{identifier}",
    operation_id = "getRun",
    summary = "Read a run",
    description = "For a very short time after the worker takes a run, the run can show `state` `queued` with `queue-position` `null`.",
    params(("identifier" = String, Path, description = "The identifier of the run, in lower-case hyphenated form.")),
    responses(
        (status = 200, description = "The run.", body = RunView),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
        (status = 404, description = "Problem `run-not-found`: no run has this identifier, the run expired, or the client cannot use the target of the run.", body = ProblemDetail, content_type = "application/problem+json"),
    ),
)]
pub async fn get(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    RunIdentifier(identifier): RunIdentifier,
) -> Result<Json<RunView>, Problem> {
    let run = run_of(&state, &caller, &identifier)?;
    Ok(Json(view(&state, &run)))
}

/// Stop the run `run`. A queued run leaves its queue at once and finishes without a start, so that
/// its place is free for another client. A run that goes on gets a stop request: the first stop
/// that a run accepts wins, so a cancel at the end of the command, or after a stop of another
/// cause, changes nothing and is a success. A finished run is a `run-finished` problem.
///
/// Every cancel of a run goes through this function.
pub async fn cancel_run(state: &ServerState, run: &Arc<Run>) -> Result<(), Problem> {
    if let Some(queue) = state.targets.get(run.target)
        && queue.remove(run.identifier).is_some()
    {
        finish_unstarted(run, Stop::Cancel, queue).await;
        return Ok(());
    }
    match run.request_stop(Stop::Cancel) {
        StopRequest::Accepted | StopRequest::AlreadyStopping | StopRequest::Ended => Ok(()),
        StopRequest::Finished => Err(Problem::new(
            ProblemType::RunFinished,
            format!("the run {} is finished", run.identifier),
        )),
    }
}

/// `POST /runs/{identifier}/cancel`: stop the run, and answer with it without waiting for the
/// stop. The client sees the end in the output, or in the run.
#[utoipa::path(
    post,
    path = "/runs/{identifier}/cancel",
    operation_id = "cancelRun",
    summary = "Cancel a run",
    description = "A queued run leaves its queue at once and finishes with `stopped-by` `cancel`. A running run gets a stop request: the server kills the command, reads its last output and recovers the board. The answer does not wait for the stop. When the command ended at the same time, the first ending wins and the cancel is a success.",
    params(("identifier" = String, Path, description = "The identifier of the run, in lower-case hyphenated form.")),
    responses(
        (status = 202, description = "The server accepted the cancel. The body is the run.", body = RunView),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
        (status = 404, description = "Problem `run-not-found`: no run has this identifier, the run expired, or the client cannot use the target of the run.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 409, description = "Problem `run-finished`: the run is finished. A client that sends a cancel again after a cut treats this answer as a success.", body = ProblemDetail, content_type = "application/problem+json"),
    ),
)]
pub async fn cancel(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    RunIdentifier(identifier): RunIdentifier,
) -> Result<(StatusCode, Json<RunView>), Problem> {
    let run = run_of(&state, &caller, &identifier)?;
    cancel_run(&state, &run).await?;
    Ok((StatusCode::ACCEPTED, Json(view(&state, &run))))
}

/// `POST /runs/{identifier}/input`: write the body to the standard input of the command. The
/// answer `204` means that the bytes are in the pipe, not that the board got them.
///
/// The state of the run is checked before the body is read, so that a client does not send 64 KiB
/// to a run that takes none. The read of the body and the write to the pipe share one deadline of
/// the client timeout.
#[utoipa::path(
    post,
    path = "/runs/{identifier}/input",
    operation_id = "sendInput",
    summary = "Send input to the command of a run",
    description = "The server writes the bytes to the standard input of the command. `204` means that the bytes are in the pipe, not that the board got them. The pipe stays open until the command ends. In line mode (the default), `nanoflash run` sends each line to the board at `\\n`. In raw mode (`raw=true` at the creation of the run), the command sends the bytes to the board as they come, unchanged. After `503` with `written`, send the rest of the bytes after `Retry-After`. Another request can write between the part that was written and the rest. A client that needs an order sends one request at a time.",
    params(("identifier" = String, Path, description = "The identifier of the run, in lower-case hyphenated form.")),
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The bytes, at most 65536."),
    responses(
        (status = 204, description = "The bytes are in the pipe of the command."),
        (status = 400, description = "Problem `bad-parameter`: the server cannot read the body.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
        (status = 404, description = "Problem `run-not-found`: no run has this identifier, the run expired, or the client cannot use the target of the run.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 408, description = "Problem `input-too-slow`: the body came slower than `client-timeout`.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 409, description = "Problem `run-not-running` (the run is queued, or its command closed its standard input) or `run-finished`.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 413, description = "Problem `input-too-large`: the body is more than 65536 bytes.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 503, description = "Problem `input-full`: the command did not read its standard input. The member `written` tells how many bytes are in the pipe.", body = ProblemDetail, content_type = "application/problem+json", headers(("Retry-After" = u64, description = "The seconds to wait before the rest of the bytes."))),
    ),
)]
pub async fn input(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    RunIdentifier(identifier): RunIdentifier,
    body: Body,
) -> Result<StatusCode, Problem> {
    let run = run_of(&state, &caller, &identifier)?;
    match run.snapshot().state {
        RunState::Queued => {
            return Err(Problem::new(
                ProblemType::RunNotRunning,
                format!(
                    "the run {} waits for its target and takes no input",
                    run.identifier
                ),
            ));
        }
        RunState::Finished => return Err(finished(&run)),
        RunState::Running => {}
    }
    let deadline = Instant::now()
        .checked_add(state.configuration.client_timeout)
        .unwrap_or_else(crate::server::far_future);
    let bytes = match timeout_at(deadline, Limited::new(body, INPUT_LIMIT).collect()).await {
        Err(_) => {
            return Err(Problem::new(
                ProblemType::InputTooSlow,
                "the input did not arrive within the client timeout of the server",
            ));
        }
        Ok(Err(error)) => return Err(body_problem(error.as_ref())),
        Ok(Ok(collected)) => collected.to_bytes(),
    };
    match run.write_input(&bytes, deadline).await {
        Ok(()) => Ok(StatusCode::NO_CONTENT),
        Err(InputFailure::Closed) => {
            // The command can end between the check above and the write.
            if run.snapshot().state == RunState::Finished {
                return Err(finished(&run));
            }
            Err(Problem::new(
                ProblemType::RunNotRunning,
                format!(
                    "the command of the run {} closed its standard input or ended",
                    run.identifier
                ),
            ))
        }
        Err(InputFailure::Full { written }) => {
            let mut problem = Problem::new(
                ProblemType::InputFull,
                format!(
                    "the command of the run {} did not read its standard input: {written} of {} bytes are written",
                    run.identifier,
                    bytes.len()
                ),
            )
            .retry_after(INPUT_RETRY);
            problem.written = Some(written);
            Err(problem)
        }
    }
}

fn finished(run: &Run) -> Problem {
    Problem::new(
        ProblemType::RunFinished,
        format!("the run {} is finished", run.identifier),
    )
}

/// The problem for a body that cannot be read: above the limit, or cut.
fn body_problem(error: &(dyn Error + 'static)) -> Problem {
    if error.is::<LengthLimitError>() {
        Problem::new(
            ProblemType::InputTooLarge,
            format!("the input is more than {INPUT_LIMIT} bytes"),
        )
    } else {
        Problem::new(
            ProblemType::BadParameter,
            format!("the body of the request cannot be read: {error}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Outcome;
    use crate::testing;
    use std::future::Future;

    /// A client that closes its connection drops the handler at any await. The run must be
    /// finished at that point, not queued in no queue.
    #[tokio::test]
    async fn a_cancel_that_is_dropped_still_finishes_the_run() {
        let directory = testing::directory();
        let (state, _stop) = testing::state(directory.path(), "queue-length = 4\n");
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let queue = &state.targets[0];
        queue.push(queue.reserve().unwrap(), Arc::clone(&run));

        // Poll the cancel once and never again: hyper drops the handler when the connection
        // closes. The first poll usually waits for the deletion of the image, but a fast disk can
        // end it at once: the run must be finished in both cases.
        let cancel = cancel_run(&state, &run);
        tokio::pin!(cancel);
        std::future::poll_fn(|context| {
            let _ = cancel.as_mut().poll(context);
            std::task::Poll::Ready(())
        })
        .await;

        assert_eq!(run.snapshot().state, RunState::Finished);
        assert_eq!(
            run.snapshot().outcome,
            Some(Outcome {
                exit_code: None,
                stop: Some(Stop::Cancel)
            })
        );
        assert_eq!(queue.queued(), 0);
    }
}
