//! The targets: the list of the targets of a client, and the creation of a run on one target.
//!
//! `POST /targets/{name}/runs` takes the image in the body and queues a run. It answers when the
//! whole image is on the disk, and does not wait for the board.
//!
//! `POST /targets/{name}/run` is the interface of the first versions of the server. It creates a
//! run, waits for it to start and streams its output. It stays until the answer `410` replaces
//! it.

use super::caller::Caller;
use super::extract::{Query, TargetName};
use super::{runs, upload};
use crate::configuration::{self, Configuration};
use crate::output::{self, KEEP_ALIVE};
use crate::problem::{Problem, ProblemType};
use crate::run::{Parameters, Run, RunDirectory, RunState, Stop};
use crate::server;
use crate::state::State as ServerState;
use axum::Json;
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::Stream;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use tokio::time::Instant;
use uuid::Uuid;

/// The most `fail-on` parameters a request can give.
const MAXIMUM_FAIL_ON: usize = 64;

/// The longest text of `until` and `fail-on`, in bytes.
const MAXIMUM_TEXT: usize = 1024;

/// A target of a client, as `GET /targets` shows it.
#[derive(Debug, Serialize)]
pub struct TargetStatus {
    pub name: String,
    /// A run or a recovery uses the board.
    pub busy: bool,
    /// The number of runs that wait for the board.
    pub queued: usize,
}

/// `GET /targets`: the targets that the client may use, whether each one is busy, and how many
/// runs wait for it.
pub async fn list(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
) -> Json<Vec<TargetStatus>> {
    let list = state
        .configuration
        .targets
        .iter()
        .zip(&state.targets)
        .enumerate()
        .filter(|(index, _)| caller.may_use(&state, *index))
        .map(|(_, (target, queue))| TargetStatus {
            name: target.name.clone(),
            busy: queue.busy(),
            queued: queue.queued(),
        })
        .collect();
    Json(list)
}

/// The query of `POST /targets/{name}/runs`: the end conditions of the run.
///
/// Each member is a list, also `until` and `timeout`, which have at most one value: the reader of
/// the query takes an empty value of an `Option` for an absent one, and the server must refuse an
/// empty text.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RunQuery {
    #[serde(default)]
    until: Vec<String>,
    #[serde(default)]
    fail_on: Vec<String>,
    #[serde(default)]
    timeout: Vec<String>,
}

/// The one value of the parameter `name`, or `None` when the query has no value for it.
fn single(name: &str, mut values: Vec<String>) -> Result<Option<String>, Problem> {
    if values.len() > 1 {
        return Err(Problem::new(
            ProblemType::BadParameter,
            format!("{name}: the parameter is given twice"),
        ));
    }
    Ok(values.pop())
}

impl RunQuery {
    /// The parameters of the run, or the reason why the query is not valid. A timeout above
    /// `maximum-timeout` becomes `maximum-timeout`.
    pub fn check(self, configuration: &Configuration) -> Result<Parameters, Problem> {
        let invalid = |message: String| Problem::new(ProblemType::BadParameter, message);
        let until = single("until", self.until)?
            .map(|text| match_text("until", &text))
            .transpose()
            .map_err(invalid)?;
        if self.fail_on.len() > MAXIMUM_FAIL_ON {
            return Err(invalid(format!(
                "fail-on: more than {MAXIMUM_FAIL_ON} texts"
            )));
        }
        let fail_on = self
            .fail_on
            .iter()
            .map(|text| match_text("fail-on", text))
            .collect::<Result<Vec<_>, _>>()
            .map_err(invalid)?;
        let timeout = match single("timeout", self.timeout)? {
            Some(value) => {
                let duration = configuration::parse_duration(&value)
                    .map_err(|message| invalid(format!("timeout: {message}")))?;
                if duration.is_zero() {
                    return Err(invalid(
                        "timeout: the duration must be more than zero".to_string(),
                    ));
                }
                duration.min(configuration.maximum_timeout)
            }
            None => configuration.default_timeout,
        };
        Ok(Parameters {
            until,
            fail_on,
            timeout,
        })
    }
}

fn parameters(query: Option<&str>, configuration: &Configuration) -> Result<Parameters, String> {
    let mut until = None;
    let mut fail_on = Vec::new();
    let mut timeout = None;
    for (key, value) in form_urlencoded::parse(query.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "until" => {
                if until.is_some() {
                    return Err("until: the parameter is given twice".to_string());
                }
                until = Some(match_text("until", &value)?);
            }
            "fail-on" => {
                if fail_on.len() >= MAXIMUM_FAIL_ON {
                    return Err(format!("fail-on: more than {MAXIMUM_FAIL_ON} texts"));
                }
                fail_on.push(match_text("fail-on", &value)?);
            }
            "timeout" => {
                if timeout.is_some() {
                    return Err("timeout: the parameter is given twice".to_string());
                }
                let duration = configuration::parse_duration(&value)
                    .map_err(|message| format!("timeout: {message}"))?;
                if duration.is_zero() {
                    return Err("timeout: the duration must be more than zero".to_string());
                }
                timeout = Some(duration.min(configuration.maximum_timeout));
            }
            other => return Err(format!("unknown parameter \"{other}\"")),
        }
    }
    Ok(Parameters {
        until,
        fail_on,
        timeout: timeout.unwrap_or(configuration.default_timeout),
    })
}

/// A text that a line of output must contain: one line, not empty, at most [`MAXIMUM_TEXT`]
/// bytes.
fn match_text(name: &str, value: &str) -> Result<String, String> {
    if value.is_empty() {
        return Err(format!("{name}: the text is empty"));
    }
    if value.len() > MAXIMUM_TEXT {
        return Err(format!(
            "{name}: the text is longer than {MAXIMUM_TEXT} bytes"
        ));
    }
    if value.contains(['\0', '\n', '\r']) {
        return Err(format!(
            "{name}: the text contains a line end or a null character"
        ));
    }
    Ok(value.to_string())
}

/// The `Content-Length` of the request, when it has one.
fn declared_length(headers: &HeaderMap) -> Result<Option<u64>, Problem> {
    let Some(value) = headers.get(header::CONTENT_LENGTH) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .map(Some)
        .ok_or_else(|| {
            Problem::new(
                ProblemType::BadParameter,
                "the Content-Length header is not a number",
            )
        })
}

fn stopping() -> Problem {
    Problem::new(ProblemType::ServerStopping, "the server is stopping")
}

fn storage_failure() -> Problem {
    Problem::new(
        ProblemType::ServerFailure,
        "the server cannot store the image",
    )
}

/// A run that its client leaves is stopped. A client leaves when it drops the response, or the
/// request while the run is queued.
struct CancelOnDrop(Arc<Run>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        // A run that is finished, or whose command ended, does not change.
        let _ = self.0.request_stop(Stop::Cancel);
    }
}

/// The output of a run, from its first record, for a client that stays: when the stream is
/// dropped before the run is finished, the run is cancelled.
struct Followed {
    stream: Pin<Box<dyn Stream<Item = std::io::Result<Bytes>> + Send>>,
    _cancel: CancelOnDrop,
}

impl Stream for Followed {
    type Item = std::io::Result<Bytes>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().stream.as_mut().poll_next(context)
    }
}

/// Take the image of a new run from the body, and queue the run. The checks keep this order:
/// the token (the caller), the name of the target, the access of the client, the parameters, the
/// length that the request declares, a place in the queue, then the upload.
///
/// The place in the queue is taken before the upload, so that the images on the disk stay
/// bounded. A request that fails leaves nothing behind.
async fn queue_run(
    state: &Arc<ServerState>,
    caller: Caller,
    name: &str,
    parameters: impl FnOnce(&Configuration) -> Result<Parameters, Problem>,
    headers: &HeaderMap,
    body: Body,
) -> Result<Arc<Run>, Problem> {
    let configuration = &state.configuration;
    let Some(client) = configuration.clients.get(caller.index) else {
        return Err(Problem::new(ProblemType::Unauthorized, "unknown token"));
    };
    // The name only selects a target of the configuration: it is never used in a path.
    let Some(index) = configuration
        .targets
        .iter()
        .position(|target| target.name == name)
    else {
        return Err(Problem::new(
            ProblemType::UnknownTarget,
            format!("no target is named \"{name}\""),
        ));
    };
    let Some(queue) = state.targets.get(index) else {
        return Err(Problem::new(
            ProblemType::ServerFailure,
            "the target has no queue",
        ));
    };
    if !client.may_use(index) {
        return Err(Problem::new(
            ProblemType::ForbiddenTarget,
            format!(
                "the client \"{}\" cannot use the target \"{name}\"",
                client.name
            ),
        ));
    }
    let parameters = parameters(configuration)?;
    let maximum = configuration.maximum_image_size;
    if let Some(length) = declared_length(headers)?
        && length > maximum
    {
        return Err(upload::too_large(maximum));
    }

    let Some(reservation) = queue.reserve() else {
        return Err(Problem::new(
            ProblemType::QueueFull,
            format!("the queue of the target \"{name}\" is full"),
        )
        .retry_after(configuration.default_timeout));
    };
    let deadline = Instant::now()
        .checked_add(configuration.queue_wait)
        .unwrap_or_else(server::far_future);
    let identifier = Uuid::now_v7();
    // A failure from here on deletes the directory.
    let mut directory = match RunDirectory::create(&state.runs_directory, identifier) {
        Ok(directory) => directory,
        Err(failure) => {
            eprintln!(
                "cannot create a run directory in {}: {failure}",
                state.runs_directory.display()
            );
            return Err(storage_failure());
        }
    };
    let partial = directory.path().join("image");
    let mut file = match tokio::fs::File::create(&partial).await {
        Ok(file) => file,
        Err(failure) => {
            eprintln!("cannot write an image in {}: {failure}", partial.display());
            return Err(storage_failure());
        }
    };
    let mut shutdown = state.shutdown.clone();
    // `biased`: once the server stops, no new run starts, even when the other branch is ready too.
    let received = tokio::select! {
        biased;
        () = crate::job::stopping(&mut shutdown) => return Err(stopping()),
        received = upload::receive(
            body,
            &mut file,
            maximum,
            deadline,
            configuration.client_timeout,
        ) => received?,
    };
    drop(file);
    let image = directory.path().join(upload::image_name(&received.head));
    if let Err(failure) = tokio::fs::rename(&partial, &image).await {
        eprintln!("cannot write an image in {}: {failure}", image.display());
        return Err(storage_failure());
    }

    let output = directory.path().join("output.ndjson");
    let size = received.size;
    let run = match Run::create(
        identifier,
        index,
        client.name.clone(),
        parameters,
        directory.path().to_path_buf(),
        image,
        output,
    ) {
        Ok(run) => run,
        Err(failure) => {
            eprintln!(
                "cannot write the output of a run in {}: {failure}",
                directory.path().display()
            );
            return Err(storage_failure());
        }
    };
    // The run owns the directory from now on.
    directory.keep();
    eprintln!(
        "target {name}, client {}, run {identifier}: image of {size} bytes",
        client.name
    );
    state.store.insert(Arc::clone(&run));
    queue.push(reservation, Arc::clone(&run));
    Ok(run)
}

/// `POST /targets/{name}/runs`: take the image in the body, queue a run and answer with it. The
/// answer does not wait for the board.
///
/// `Location` is relative, so that it also resolves behind a proxy that adds a path prefix.
pub async fn create(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    TargetName(name): TargetName,
    query: Result<Query<RunQuery>, Problem>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Problem> {
    // The query is checked after the access of the client: its error comes later.
    let parameters = move |configuration: &Configuration| {
        query.and_then(|Query(query)| query.check(configuration))
    };
    let run = queue_run(&state, caller, &name, parameters, &headers, body).await?;
    let mut response = (StatusCode::CREATED, Json(runs::view(&state, &run))).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(location) = HeaderValue::from_str(&format!("../../runs/{}", run.identifier)) {
        headers.insert(header::LOCATION, location);
    }
    Ok(response)
}

/// `POST /targets/{name}/run`: take the image in the body, queue a run, wait for it to start and
/// stream its output.
pub async fn run(
    State(state): State<Arc<ServerState>>,
    caller: Caller,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Problem> {
    let parameters = |configuration: &Configuration| {
        parameters(query.as_deref(), configuration)
            .map_err(|message| Problem::new(ProblemType::BadParameter, message))
    };
    let run = queue_run(&state, caller, &name, parameters, &headers, body).await?;
    let configuration = &state.configuration;
    // The client that leaves cancels its run, whether it is queued or running.
    let cancel = CancelOnDrop(Arc::clone(&run));
    let mut states = run.state_changes();

    // The wait is bounded by the queue wait of the server, and by the stop of the server: the
    // queue ends a queued run after the queue wait, and the worker ends it when the server
    // stops.
    let _ = states.wait_for(|state| *state != RunState::Queued).await;
    let snapshot = run.snapshot();
    if snapshot.started_at.is_none() {
        return Err(match snapshot.outcome.and_then(|outcome| outcome.stop) {
            Some(Stop::QueueWait) => Problem::new(
                ProblemType::QueueFull,
                format!(
                    "the target \"{name}\" stayed busy for {}",
                    configuration::format_duration(configuration.queue_wait)
                ),
            )
            .retry_after(configuration.default_timeout),
            Some(Stop::Shutdown) => stopping(),
            _ => Problem::new(ProblemType::ServerFailure, "the run did not start"),
        });
    }

    let stream = Followed {
        stream: Box::pin(output::follow(run, 0, true, KEEP_ALIVE)),
        _cancel: cancel,
    };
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
