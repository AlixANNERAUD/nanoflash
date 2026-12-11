//! The targets: the list of the targets of a client, and the creation of a run on one target.
//!
//! `POST /targets/{name}/runs` takes the image in the body and queues a run. It answers when the
//! whole image is on the disk, and does not wait for the board.
//!
//! `POST /targets/{name}/run` is the interface of the first versions of the server. It answers
//! `410` and queues nothing.

use super::caller::Caller;
use super::extract::{Query, TargetName};
use super::{runs, upload};
use crate::configuration::{self, Configuration};
use crate::output::OutputFile;
use crate::problem::{Problem, ProblemDetail, ProblemType};
use crate::run::{Parameters, Run, RunDirectory, RunView};
use crate::server;
use crate::state::State as ServerState;
use axum::Json;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::time::Instant;
use utoipa::ToSchema;
use uuid::Uuid;

/// The most `fail-on` parameters a request can give.
const MAXIMUM_FAIL_ON: usize = 64;

/// The longest text of `until` and `fail-on`, in bytes.
const MAXIMUM_TEXT: usize = 1024;

/// A target of a client, as `GET /targets` shows it.
#[derive(Debug, Serialize, ToSchema)]
pub struct TargetStatus {
    pub name: String,
    /// A run or a recovery uses the board.
    pub busy: bool,
    /// The number of runs that wait for the board.
    #[schema(minimum = 0)]
    pub queued: usize,
}

/// `GET /targets`: the targets that the client may use, whether each one is busy, and how many
/// runs wait for it.
#[utoipa::path(
    get,
    path = "/targets",
    operation_id = "listTargets",
    summary = "List the targets of the client",
    description = "The answer holds the targets that the client may use. `busy` stays `true` while a run or a recovery uses the board.",
    responses(
        (status = 200, description = "The targets of the client.", body = Vec<TargetStatus>),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
    ),
)]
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

/// The query of `POST /targets/{name}/runs`: the end conditions of the run, and its input mode.
///
/// Each member is a list, also `until`, `timeout` and `raw`, which have at most one value: the
/// reader of the query takes an empty value of an `Option` for an absent one, and the server must
/// refuse an empty text.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct RunQuery {
    #[serde(default)]
    until: Vec<String>,
    #[serde(default)]
    fail_on: Vec<String>,
    #[serde(default)]
    timeout: Vec<String>,
    #[serde(default)]
    raw: Vec<String>,
}

/// The one value of the parameter `name`, or `None` when the query has no value for it.
pub(super) fn single(name: &str, mut values: Vec<String>) -> Result<Option<String>, Problem> {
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
        let raw = match single("raw", self.raw)?.as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err(invalid("raw: the value must be true or false".to_string())),
        };
        Ok(Parameters {
            until,
            fail_on,
            timeout,
            raw,
        })
    }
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
        OutputFile {
            path: output,
            maximum: configuration.maximum_output_size,
        },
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
#[utoipa::path(
    post,
    path = "/targets/{name}/runs",
    operation_id = "createRun",
    summary = "Create a run of an image on a target",
    description = "The answer comes when the whole image is on the disk of the server. It does not wait for the board. The run is `queued` until its turn. The runs of a target start in the order in which their images were complete. `queue-wait` of the server limits how long a run stays queued.",
    params(
        ("name" = String, Path, description = "The name of the target."),
        ("until" = Option<String>, Query, description = "A text. The run ends with the result `passed` when a line of output contains it."),
        ("fail-on" = Option<Vec<String>>, Query, style = Form, explode = true, description = "A text. The run ends with the result `failed` when a line of output contains it. Repeat the parameter for more texts."),
        ("timeout" = Option<String>, Query, description = "The time limit of the command, such as `60s`. The server lowers a value above its `maximum-timeout`."),
        ("raw" = Option<bool>, Query, description = "`true`: the command runs in raw input mode and sends the bytes of `POST /runs/{identifier}/input` to the board unchanged. The default is `false`: the command runs in line mode. Raw mode needs a `nanoflash` command that accepts `--raw` with a pipe on standard input. With an older command, the run fails: the command ends with an error before it watches the board."),
    ),
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The image: an ELF file, an Intel HEX file or a binary file."),
    responses(
        (status = 201, description = "The run exists and is queued.", body = RunView, headers(("Location" = String, description = "The relative reference `../../runs/{identifier}`."), ("Cache-Control" = String, description = "`no-store`"))),
        (status = 400, description = "Problem `bad-parameter` (a parameter of the query or the `Content-Length` is not valid, or the server cannot read the body) or `empty-image` (the body is empty).", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 401, description = "Problem `unauthorized`: the token is missing or unknown.", body = ProblemDetail, content_type = "application/problem+json", headers(("WWW-Authenticate" = String, description = "`Bearer`"))),
        (status = 403, description = "Problem `forbidden-target`: the client cannot use the target.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 404, description = "Problem `unknown-target`: no target has this name.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 408, description = "Problem `image-too-slow`: the image did not arrive in time.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 413, description = "Problem `image-too-large`: the image is more than `maximum-image-size`.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 503, description = "Problem `queue-full` (the queue of the target is full), `server-stopping` or `server-failure`.", body = ProblemDetail, content_type = "application/problem+json", headers(("Retry-After" = u64, description = "Only for `queue-full`: the seconds to wait before a new try."))),
    ),
)]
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

/// The text of the answer to the old endpoint. The released client shows the member `error` of
/// the answer to its user, so the text tells what to do.
const OLD_INTERFACE: &str = "this server has a new interface: update nanoflash to use it";

/// `POST /targets/{name}/run`: the interface of the first versions of the server. The released
/// client sends its whole image before it reads an answer, so the server reads and discards the
/// body, within the limits of an upload, and then answers `410`.
///
/// The answer needs no token and names no target: it tells the same to every client, and the
/// server queues no run.
#[utoipa::path(
    post,
    path = "/targets/{name}/run",
    operation_id = "runOnTargetOldInterface",
    summary = "The interface of the first versions of the server",
    description = "The server reads and discards the body, then answers `410`. Use `POST /targets/{name}/runs`. The answer needs no token.",
    params(("name" = String, Path, description = "The name of the target. The server does not use it.")),
    request_body(content = Vec<u8>, content_type = "application/octet-stream", description = "The image. The server discards it."),
    responses(
        (status = 400, description = "Problem `bad-parameter`: the server cannot read the body.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 408, description = "Problem `image-too-slow`: the image did not arrive in time.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 410, description = "Problem `client-too-old`: the server has a new interface.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 413, description = "Problem `image-too-large`: the image is more than `maximum-image-size`.", body = ProblemDetail, content_type = "application/problem+json"),
        (status = 503, description = "Problem `server-stopping`: the server is stopping.", body = ProblemDetail, content_type = "application/problem+json"),
    ),
)]
pub async fn gone(
    State(state): State<Arc<ServerState>>,
    headers: HeaderMap,
    body: Body,
) -> Problem {
    let configuration = &state.configuration;
    let maximum = configuration.maximum_image_size;
    if let Ok(Some(length)) = declared_length(&headers)
        && length > maximum
    {
        return upload::too_large(maximum);
    }
    let deadline = Instant::now()
        .checked_add(configuration.queue_wait)
        .unwrap_or_else(server::far_future);
    let mut shutdown = state.shutdown.clone();
    // `biased`, as in `queue_run`: a client that sends slowly does not hold the connection while
    // the server stops.
    let mut sink = tokio::io::sink();
    let received = tokio::select! {
        biased;
        () = crate::job::stopping(&mut shutdown) => return stopping(),
        received = upload::receive(
            body,
            &mut sink,
            maximum,
            deadline,
            configuration.client_timeout,
        ) => received,
    };
    match received {
        // A client with no image is too old as well: the new interface is the cause.
        Ok(_)
        | Err(Problem {
            kind: ProblemType::EmptyImage,
            ..
        }) => Problem::new(ProblemType::ClientTooOld, OLD_INTERFACE),
        Err(problem) => problem,
    }
}
