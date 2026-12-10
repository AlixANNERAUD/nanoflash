//! The targets: the list of the targets of a client, and the run of an image on one target.

use super::caller::Caller;
use super::upload;
use crate::configuration::{self, Configuration};
use crate::job::{self, Invocation, Stop};
use crate::problem::{Problem, ProblemType};
use crate::server::{self, ConnectionAbort};
use axum::Extension;
use axum::body::Body;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use hyper::body::{Body as HttpBody, Frame};
use serde::Serialize;
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

/// The most `fail-on` parameters a request can give.
const MAXIMUM_FAIL_ON: usize = 64;

/// The longest text of `until` and `fail-on`, in bytes.
const MAXIMUM_TEXT: usize = 1024;

/// The number of output lines the server holds for a slow client before the command waits.
const CHANNEL_LINES: usize = 64;

/// The prefix of the directory of each job in the directory of the jobs.
pub const JOB_PREFIX: &str = "job-";

/// The lines of a job, as the job task sends them. The body ends when the task drops its
/// sender. When the client disconnects, the server drops the body, and the task sees that its
/// sender is closed.
struct ChannelBody {
    receiver: mpsc::Receiver<Bytes>,
}

impl HttpBody for ChannelBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Infallible>>> {
        self.get_mut()
            .receiver
            .poll_recv(context)
            .map(|line| line.map(|line| Ok(Frame::data(line))))
    }
}

#[derive(Serialize)]
struct TargetStatus<'a> {
    name: &'a str,
    busy: bool,
}

/// `GET /targets`: the targets that the client may use, and whether each one is busy.
pub async fn list(State(state): State<Arc<server::State>>, caller: Caller) -> Response {
    let list: Vec<TargetStatus<'_>> = state
        .configuration
        .targets
        .iter()
        .zip(&state.queues)
        .enumerate()
        .filter(|(index, _)| {
            state
                .configuration
                .clients
                .get(caller.index)
                .is_some_and(|client| client.may_use(*index))
        })
        .map(|(_, (target, queue))| TargetStatus {
            name: &target.name,
            busy: queue.busy(),
        })
        .collect();
    let body = serde_json::to_vec(&list).unwrap_or_default();
    let mut response = Response::new(Body::from(body));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

/// The parameters of `POST /targets/{name}/run`.
#[derive(Debug, PartialEq, Eq)]
struct Parameters {
    until: Option<String>,
    fail_on: Vec<String>,
    timeout: Duration,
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

/// `POST /targets/{name}/run`: take the image in the body, wait for the target, run the image and
/// stream the output.
pub async fn run(
    State(state): State<Arc<server::State>>,
    caller: Caller,
    Path(name): Path<String>,
    RawQuery(query): RawQuery,
    Extension(ConnectionAbort(abort)): Extension<ConnectionAbort>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, Problem> {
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
    let (Some(target), Some(queue)) = (configuration.targets.get(index), state.queues.get(index))
    else {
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
    let parameters = parameters(query.as_deref(), configuration)
        .map_err(|message| Problem::new(ProblemType::BadParameter, message))?;
    let maximum = configuration.maximum_image_size;
    if let Some(length) = declared_length(&headers)?
        && length > maximum
    {
        return Err(upload::too_large(maximum));
    }

    let Some(ticket) = queue.enter() else {
        return Err(Problem::new(
            ProblemType::QueueFull,
            format!("the queue of the target \"{name}\" is full"),
        )
        .retry_after(configuration.default_timeout));
    };
    let deadline = Instant::now()
        .checked_add(configuration.queue_wait)
        .unwrap_or_else(server::far_future);
    let directory = match tempfile::Builder::new()
        .prefix(JOB_PREFIX)
        .tempdir_in(&state.jobs_directory)
    {
        Ok(directory) => directory,
        Err(failure) => {
            eprintln!(
                "cannot create a job directory in {}: {failure}",
                state.jobs_directory.display()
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
    // `biased`: once the server stops, no new job starts, even when the other branch is ready too.
    let received = tokio::select! {
        biased;
        () = job::stopping(&mut shutdown) => return Err(stopping()),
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
    let size = received.size;

    let waited = tokio::select! {
        biased;
        () = job::stopping(&mut shutdown) => return Err(stopping()),
        waited = tokio::time::timeout_at(deadline, queue.wait(ticket)) => waited,
    };
    let permit = match waited {
        Ok(Some(permit)) => permit,
        Ok(None) => {
            return Err(Problem::new(
                ProblemType::ServerFailure,
                "the queue is closed",
            ));
        }
        Err(_) => {
            return Err(Problem::new(
                ProblemType::QueueFull,
                format!(
                    "the target \"{name}\" stayed busy for {}",
                    configuration::format_duration(configuration.queue_wait)
                ),
            )
            .retry_after(configuration.default_timeout));
        }
    };

    let invocation = Invocation {
        command: configuration.command.clone(),
        image,
        manifest: target.manifest.clone(),
        board: target.board.clone(),
        port: target.port.clone(),
        until: parameters.until,
        fail_on: parameters.fail_on,
        timeout: parameters.timeout,
    };
    let description = format!("target {name}, client {}", client.name);
    if *shutdown.borrow() {
        return Err(stopping());
    }
    let child = match invocation.spawn(directory.path()) {
        Ok(child) => child,
        Err(failure) => {
            eprintln!(
                "{description}: cannot start {}: {failure}",
                configuration.command.display()
            );
            return Err(Problem::new(
                ProblemType::ServerFailure,
                "the server cannot start nanoflash",
            ));
        }
    };
    eprintln!("{description}: run started, image of {size} bytes");

    // The time limit of the command, rounded up to whole seconds as the command gets it, and the
    // time of the flash.
    let limit = Duration::from_secs(job::whole_seconds(parameters.timeout))
        .saturating_add(configuration.flash_allowance);
    let run_deadline = Instant::now()
        .checked_add(limit)
        .unwrap_or_else(server::far_future);
    let recover = target.recover.clone();
    let recover_timeout = configuration.recover_timeout;
    let (sender, receiver) = mpsc::channel(CHANNEL_LINES);
    let watch = job::Watch {
        sender,
        deadline: run_deadline,
        client_timeout: configuration.client_timeout,
        shutdown: state.shutdown.clone(),
    };
    let running = state.running.enter();
    tokio::spawn(async move {
        let _running = running;
        let outcome = job::supervise(child, watch, &description).await;
        let stop = match outcome.stop {
            None => "",
            Some(Stop::Deadline) => ", stopped at the deadline",
            Some(Stop::Disconnected) => ", stopped because the client disconnected",
            Some(Stop::Stalled) => ", stopped because the client stopped reading",
            Some(Stop::Shutdown) => ", stopped because the server stops",
        };
        // A client can stop reading after a command that ended at the deadline or at the stop
        // of the server too.
        let stall = if outcome.stalled_after_end {
            ", the client stopped reading after the command ended"
        } else {
            ""
        };
        eprintln!(
            "{description}: run ended with exit code {}{stop}{stall}",
            outcome.exit_code
        );
        if outcome.client_stalled() {
            // The response cannot end while the client does not read: close the connection.
            abort.notify_one();
        }
        if let Err(failure) = directory.close() {
            eprintln!("{description}: cannot delete the image: {failure}");
        }
        if outcome.needs_recovery() && !recover.is_empty() {
            job::recover(&recover, recover_timeout, &description).await;
        }
        // The next job of the target starts only after the recovery.
        drop(permit);
    });

    let mut response = Response::new(Body::new(ChannelBody { receiver }));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // nginx passes each line on at once, instead of holding the response in its buffer.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    Ok(response.into_response())
}
