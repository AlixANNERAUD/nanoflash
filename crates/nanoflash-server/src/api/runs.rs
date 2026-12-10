//! The runs: the resource of one run and its output.

use super::caller::Caller;
use super::extract::{Query, RunIdentifier};
use crate::job;
use crate::output::{self, KEEP_ALIVE};
use crate::problem::{Problem, ProblemType};
use crate::run::{Run, RunState, RunView};
use crate::state::State as ServerState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::Response;
use jiff::Timestamp;
use serde::Deserialize;
use std::sync::Arc;
use uuid::Uuid;

/// The query of `GET /runs/{identifier}/output`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputQuery {
    /// The index of the first record to send. The default is 0.
    from: Option<u64>,
    /// Wait for new records until the run is finished. The default is `false`.
    follow: Option<bool>,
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
    let run = Uuid::parse_str(identifier)
        .ok()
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
pub async fn output(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    RunIdentifier(identifier): RunIdentifier,
    Query(query): Query<OutputQuery>,
) -> Result<Response, Problem> {
    let run = run_of(&state, &caller, &identifier)?;
    let from = query.from.unwrap_or(0);
    let records = run.progress().borrow().records;
    if from > records {
        return Err(Problem::new(
            ProblemType::BadParameter,
            format!("from: the value {from} is more than the {records} records of the run"),
        ));
    }
    let stream = output::follow(run, from, query.follow.unwrap_or(false), KEEP_ALIVE);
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
