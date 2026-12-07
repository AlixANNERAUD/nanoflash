//! The HTTP interface: `GET /health`, `GET /targets` and `POST /targets/{name}/run`.
//!
//! The server speaks HTTP/1.1 without TLS: a reverse proxy in front of it does TLS. Every
//! address except `/health` needs `Authorization: Bearer <token>`.

use crate::authentication;
use crate::configuration::{self, Client, Configuration};
use crate::job::{self, Invocation, Stop};
use crate::queue::Queue;
use bytes::Bytes;
use http_body_util::{BodyExt, Either, Full};
use hyper::body::{Body, Frame, Incoming};
use hyper::header::{self, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Serialize;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, watch};
use tokio::time::Instant;

/// The most `fail-on` parameters a request can give.
const MAXIMUM_FAIL_ON: usize = 64;

/// The longest text of `until` and `fail-on`, in bytes.
const MAXIMUM_TEXT: usize = 1024;

/// The number of output lines the server holds for a slow client before the command waits.
const CHANNEL_LINES: usize = 64;

/// The prefix of the directory of each job in the directory of the jobs.
const JOB_PREFIX: &str = "job-";

/// How long the server waits before it accepts again after an error, such as too many open
/// files.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// How long the server waits for its jobs and its connections to end when it stops.
const SHUTDOWN_TIME: Duration = Duration::from_secs(15);

// A job that the stop of the server stops ends before the server.
const _: () = assert!(job::SHUTDOWN_JOB_TIME.as_millis() < SHUTDOWN_TIME.as_millis());

/// The configuration, the queue of each target and what the server needs to stop.
struct State {
    configuration: Configuration,
    /// The queue of each target, at the index of the target in the configuration.
    queues: Vec<Queue>,
    /// The directory of the jobs, below the state directory.
    jobs_directory: PathBuf,
    /// Becomes `true` when the server stops.
    shutdown: watch::Receiver<bool>,
    /// The jobs that run, so that the server waits for them when it stops.
    running: Arc<Counter>,
}

/// A number of running tasks.
#[derive(Default)]
struct Counter(AtomicUsize);

/// One running task of a [`Counter`].
struct Running(Arc<Counter>);

impl Counter {
    fn enter(self: &Arc<Self>) -> Running {
        self.0.fetch_add(1, Ordering::AcqRel);
        Running(Arc::clone(self))
    }

    fn count(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The body of a response: a whole text, or the lines of a job as they come.
type ResponseBody = Either<Full<Bytes>, ChannelBody>;

/// The lines of a job, as the job task sends them. The body ends when the task drops its
/// sender. When the client disconnects, the server drops the body, and the task sees that its
/// sender is closed.
pub struct ChannelBody {
    receiver: mpsc::Receiver<Bytes>,
}

impl Body for ChannelBody {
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

/// Listen on the address of the configuration and serve requests until the process gets
/// `SIGINT` or `SIGTERM`. Then stop accepting, stop the jobs, and wait for them and for the
/// connections for at most [`SHUTDOWN_TIME`].
pub async fn serve(configuration: Configuration) -> Result<(), String> {
    // The lock is held until the server ends.
    let (_lock, jobs_directory) = prepare_state_directory(&configuration.state_directory)?;
    let listener = TcpListener::bind(configuration.listen)
        .await
        .map_err(|error| format!("cannot listen on {}: {error}", configuration.listen))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("cannot read the address of the server: {error}"))?;
    // The tests read the port from this line.
    println!("listening on http://{address}");
    let queues = configuration
        .targets
        .iter()
        .map(|_| Queue::new(configuration.queue_length))
        .collect();
    let maximum_connections = configuration.maximum_connections;
    let connections = Arc::new(Semaphore::new(maximum_connections));
    let (stop, shutdown) = watch::channel(false);
    let running = Arc::new(Counter::default());
    let state = Arc::new(State {
        configuration,
        queues,
        jobs_directory,
        shutdown,
        running: Arc::clone(&running),
    });

    let signal = shutdown_signal();
    tokio::pin!(signal);
    loop {
        // Each connection holds a permit: past the maximum, the server accepts no connection
        // until one ends.
        let permit = tokio::select! {
            permit = Arc::clone(&connections).acquire_owned() => match permit {
                Ok(permit) => permit,
                Err(_) => break,
            },
            () = &mut signal => break,
        };
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    eprintln!("cannot accept a connection: {error}");
                    tokio::time::sleep(ACCEPT_PAUSE).await;
                    continue;
                }
            },
            () = &mut signal => break,
        };
        tokio::spawn(connection(Arc::clone(&state), stream, peer, permit));
    }

    eprintln!("stopping: the server stops its jobs");
    drop(listener);
    let _ = stop.send(true);
    let end = Instant::now() + SHUTDOWN_TIME;
    while (running.count() > 0 || connections.available_permits() < maximum_connections)
        && Instant::now() < end
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if running.count() > 0 {
        eprintln!("stopping: {} jobs did not end in time", running.count());
    }
    Ok(())
}

/// Serve the requests of one connection. The connection ends when the client closes it, when
/// a job tells that its client stopped reading, or when the server stops.
async fn connection(
    state: Arc<State>,
    stream: TcpStream,
    peer: SocketAddr,
    _permit: OwnedSemaphorePermit,
) {
    let abort = Arc::new(Notify::new());
    let service = service_fn({
        let state = Arc::clone(&state);
        let abort = Arc::clone(&abort);
        move |request| {
            let state = Arc::clone(&state);
            let abort = Arc::clone(&abort);
            async move { Ok::<_, Infallible>(handle(&state, &abort, request).await) }
        }
    });
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(state.configuration.client_timeout)
        .serve_connection(TokioIo::new(stream), service);
    tokio::pin!(connection);
    let mut shutdown = state.shutdown.clone();
    let result = tokio::select! {
        result = connection.as_mut() => Some(result),
        () = abort.notified() => {
            eprintln!("connection from {peer}: closed, the client stopped reading");
            None
        }
        () = job::stopping(&mut shutdown) => {
            // Finish the response in progress, then close.
            connection.as_mut().graceful_shutdown();
            tokio::time::timeout(SHUTDOWN_TIME, connection.as_mut()).await.ok()
        }
    };
    if let Some(Err(error)) = result
        && !error.is_incomplete_message()
    {
        eprintln!("connection from {peer}: {error}");
    }
}

/// Create the state directory, private to the user of the server, and lock it, so that a second
/// server refuses it. Create the directory of the jobs in it, and delete the jobs that a stopped
/// server left there. Return the lock file and the directory of the jobs.
fn prepare_state_directory(directory: &Path) -> Result<(std::fs::File, PathBuf), String> {
    let create = |path: &Path| {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(path)
            .map_err(|error| format!("state-directory: cannot create {}: {error}", path.display()))
    };
    create(directory)?;
    let lock_path = directory.join("lock");
    let lock = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(|error| {
            format!(
                "state-directory: cannot open {}: {error}",
                lock_path.display()
            )
        })?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(format!(
                "state-directory: another server uses {}",
                directory.display()
            ));
        }
        Err(std::fs::TryLockError::Error(error)) => {
            return Err(format!(
                "state-directory: cannot lock {}: {error}",
                lock_path.display()
            ));
        }
    }
    let jobs = directory.join("jobs");
    create(&jobs)?;
    let entries = std::fs::read_dir(&jobs)
        .map_err(|error| format!("state-directory: cannot read {}: {error}", jobs.display()))?;
    for entry in entries.flatten() {
        let stale = entry.file_name().to_string_lossy().starts_with(JOB_PREFIX)
            && entry.file_type().is_ok_and(|kind| kind.is_dir());
        if stale && let Err(error) = std::fs::remove_dir_all(entry.path()) {
            eprintln!("cannot delete {}: {error}", entry.path().display());
        }
    }
    Ok((lock, jobs))
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = terminate.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// The addresses of the server.
enum Route<'a> {
    Health,
    Targets,
    Run(&'a str),
}

fn route(path: &str) -> Option<Route<'_>> {
    match path {
        "/health" => Some(Route::Health),
        "/targets" => Some(Route::Targets),
        _ => {
            let name = path.strip_prefix("/targets/")?.strip_suffix("/run")?;
            (!name.is_empty() && !name.contains('/')).then_some(Route::Run(name))
        }
    }
}

async fn handle(
    state: &State,
    abort: &Arc<Notify>,
    request: Request<Incoming>,
) -> Response<ResponseBody> {
    let path = request.uri().path().to_owned();
    let Some(route) = route(&path) else {
        return error(StatusCode::NOT_FOUND, "no such address");
    };
    let method = request.method().clone();
    match route {
        Route::Health if method == Method::GET => text(StatusCode::OK, "ok"),
        Route::Targets if method == Method::GET => match authenticate(state, &request) {
            Ok(client) => targets(state, client),
            Err(response) => response,
        },
        Route::Health | Route::Targets => method_not_allowed("GET"),
        Route::Run(name) if method == Method::POST => match authenticate(state, &request) {
            Ok(client) => run(state, abort, client, name, request).await,
            Err(response) => response,
        },
        Route::Run(_) => method_not_allowed("POST"),
    }
}

/// The client of the token of the request, or the `401` response.
fn authenticate<'a>(
    state: &'a State,
    request: &Request<Incoming>,
) -> Result<&'a Client, Response<ResponseBody>> {
    let Some(header) = request.headers().get(header::AUTHORIZATION) else {
        return Err(unauthorized("the request has no Authorization header"));
    };
    let Some(token) = authentication::bearer_token(header.as_bytes()) else {
        return Err(unauthorized(
            "the Authorization header must be \"Bearer <token>\"",
        ));
    };
    let digest = authentication::digest(token);
    let clients = &state.configuration.clients;
    authentication::find(clients.iter().map(|client| client.token_sha256), &digest)
        .and_then(|index| clients.get(index))
        .ok_or_else(|| unauthorized("unknown token"))
}

#[derive(Serialize)]
struct TargetStatus<'a> {
    name: &'a str,
    busy: bool,
}

fn targets(state: &State, client: &Client) -> Response<ResponseBody> {
    let list: Vec<TargetStatus<'_>> = state
        .configuration
        .targets
        .iter()
        .zip(&state.queues)
        .enumerate()
        .filter(|(index, _)| client.may_use(*index))
        .map(|(_, (target, queue))| TargetStatus {
            name: &target.name,
            busy: queue.busy(),
        })
        .collect();
    let body = serde_json::to_vec(&list).unwrap_or_default();
    response(StatusCode::OK, "application/json", Bytes::from(body))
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

async fn run(
    state: &State,
    abort: &Arc<Notify>,
    client: &Client,
    name: &str,
    request: Request<Incoming>,
) -> Response<ResponseBody> {
    let configuration = &state.configuration;
    // The name only selects a target of the configuration: it is never used in a path.
    let Some(index) = configuration
        .targets
        .iter()
        .position(|target| target.name == name)
    else {
        return error(
            StatusCode::NOT_FOUND,
            &format!("no target is named \"{name}\""),
        );
    };
    let (Some(target), Some(queue)) = (configuration.targets.get(index), state.queues.get(index))
    else {
        return error(StatusCode::INTERNAL_SERVER_ERROR, "the target has no queue");
    };
    if !client.may_use(index) {
        return error(
            StatusCode::FORBIDDEN,
            &format!(
                "the client \"{}\" cannot use the target \"{name}\"",
                client.name
            ),
        );
    }
    let parameters = match parameters(request.uri().query(), configuration) {
        Ok(parameters) => parameters,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    let maximum = configuration.maximum_image_size;
    match declared_length(&request) {
        Ok(Some(length)) if length > maximum => return too_large(maximum),
        Ok(_) => {}
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    }

    let Some(ticket) = queue.enter() else {
        let mut response = error(
            StatusCode::SERVICE_UNAVAILABLE,
            &format!("the queue of the target \"{name}\" is full"),
        );
        retry_after(&mut response, configuration.default_timeout);
        return response;
    };
    let deadline = Instant::now()
        .checked_add(configuration.queue_wait)
        .unwrap_or_else(far_future);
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
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the server cannot store the image",
            );
        }
    };
    let mut shutdown = state.shutdown.clone();
    // `biased`: once the server stops, no new job starts, even when the other branch is ready too.
    let received = tokio::select! {
        biased;
        () = job::stopping(&mut shutdown) => return stopping(),
        received = receive(
            request.into_body(),
            directory.path(),
            maximum,
            deadline,
            configuration.client_timeout,
        ) => received,
    };
    let (image, size) = match received {
        Ok(image) => image,
        Err(response) => return response,
    };

    let waited = tokio::select! {
        biased;
        () = job::stopping(&mut shutdown) => return stopping(),
        waited = tokio::time::timeout_at(deadline, queue.wait(ticket)) => waited,
    };
    let permit = match waited {
        Ok(Some(permit)) => permit,
        Ok(None) => return error(StatusCode::INTERNAL_SERVER_ERROR, "the queue is closed"),
        Err(_) => {
            let mut response = error(
                StatusCode::SERVICE_UNAVAILABLE,
                &format!(
                    "the target \"{name}\" stayed busy for {}",
                    configuration::format_duration(configuration.queue_wait)
                ),
            );
            retry_after(&mut response, configuration.default_timeout);
            return response;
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
        return stopping();
    }
    let child = match invocation.spawn(directory.path()) {
        Ok(child) => child,
        Err(failure) => {
            eprintln!(
                "{description}: cannot start {}: {failure}",
                configuration.command.display()
            );
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "the server cannot start nanoflash",
            );
        }
    };
    eprintln!("{description}: run started, image of {size} bytes");

    // The time limit of the command, rounded up to whole seconds as the command gets it, and the
    // time of the flash.
    let limit = Duration::from_secs(job::whole_seconds(parameters.timeout))
        .saturating_add(configuration.flash_allowance);
    let run_deadline = Instant::now().checked_add(limit).unwrap_or_else(far_future);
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
    let abort = Arc::clone(abort);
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

    let mut response = Response::new(Either::Right(ChannelBody { receiver }));
    let headers = response.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-ndjson"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // nginx passes each line on at once, instead of holding the response in its buffer.
    headers.insert("x-accel-buffering", HeaderValue::from_static("no"));
    response
}

/// The `Content-Length` of the request, when it has one.
fn declared_length(request: &Request<Incoming>) -> Result<Option<u64>, &'static str> {
    let Some(value) = request.headers().get(header::CONTENT_LENGTH) else {
        return Ok(None);
    };
    value
        .to_str()
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .map(Some)
        .ok_or("the Content-Length header is not a number")
}

/// Write the body of the request into `directory`, at most `maximum` bytes, before `deadline`.
/// Return the image file and its size. The name of the file tells `nanoflash run` its format:
/// `image.elf` for an ELF file, `image.hex` for Intel HEX, `image.bin` for anything else.
async fn receive(
    mut body: Incoming,
    directory: &Path,
    maximum: u64,
    deadline: Instant,
    client_timeout: Duration,
) -> Result<(PathBuf, u64), Response<ResponseBody>> {
    let storage_error = |failure: std::io::Error| {
        eprintln!(
            "cannot write an image in {}: {failure}",
            directory.display()
        );
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "the server cannot store the image",
        )
    };
    let partial = directory.join("image");
    let mut file = tokio::fs::File::create(&partial)
        .await
        .map_err(storage_error)?;
    let mut size: u64 = 0;
    let mut head: Vec<u8> = Vec::with_capacity(HEAD_LENGTH);
    loop {
        // The whole image must arrive before the deadline, and each part within the client
        // timeout.
        let part_deadline = deadline.min(Instant::now() + client_timeout);
        let frame = match tokio::time::timeout_at(part_deadline, body.frame()).await {
            Err(_) => {
                return Err(error(
                    StatusCode::REQUEST_TIMEOUT,
                    "the image did not arrive in time",
                ));
            }
            Ok(None) => break,
            Ok(Some(Err(failure))) => {
                return Err(error(
                    StatusCode::BAD_REQUEST,
                    &format!("cannot read the image: {failure}"),
                ));
            }
            Ok(Some(Ok(frame))) => frame,
        };
        let Ok(data) = frame.into_data() else {
            continue;
        };
        size = size.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        if size > maximum {
            return Err(too_large(maximum));
        }
        let missing = HEAD_LENGTH.saturating_sub(head.len());
        head.extend_from_slice(data.get(..missing.min(data.len())).unwrap_or_default());
        file.write_all(&data).await.map_err(storage_error)?;
    }
    file.flush().await.map_err(storage_error)?;
    drop(file);
    if size == 0 {
        return Err(error(StatusCode::BAD_REQUEST, "the request has no image"));
    }
    let image = directory.join(image_name(&head));
    tokio::fs::rename(&partial, &image)
        .await
        .map_err(storage_error)?;
    Ok((image, size))
}

/// The number of bytes the server reads to find the format of an image.
const HEAD_LENGTH: usize = 16;

/// The name of the image file, from its first bytes.
fn image_name(head: &[u8]) -> &'static str {
    // A record of Intel HEX starts with ':', the length, the address and the type: at least 8
    // hexadecimal digits.
    let intel_hex = head.first() == Some(&b':')
        && head
            .get(1..9)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
    if head.starts_with(b"\x7fELF") {
        "image.elf"
    } else if intel_hex {
        "image.hex"
    } else {
        "image.bin"
    }
}

fn stopping() -> Response<ResponseBody> {
    error(StatusCode::SERVICE_UNAVAILABLE, "the server is stopping")
}

fn far_future() -> Instant {
    Instant::now() + configuration::MAXIMUM_DURATION
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
}

fn error(status: StatusCode, message: &str) -> Response<ResponseBody> {
    let body = serde_json::to_vec(&ErrorBody { error: message }).unwrap_or_default();
    response(status, "application/json", Bytes::from(body))
}

fn text(status: StatusCode, text: &'static str) -> Response<ResponseBody> {
    response(status, "text/plain", Bytes::from_static(text.as_bytes()))
}

fn response(status: StatusCode, content_type: &'static str, body: Bytes) -> Response<ResponseBody> {
    let mut response = Response::new(Either::Left(Full::new(body)));
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn unauthorized(message: &str) -> Response<ResponseBody> {
    let mut response = error(StatusCode::UNAUTHORIZED, message);
    response
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    response
}

fn method_not_allowed(allowed: &'static str) -> Response<ResponseBody> {
    let mut response = error(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
    response
        .headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static(allowed));
    response
}

fn too_large(maximum: u64) -> Response<ResponseBody> {
    error(
        StatusCode::PAYLOAD_TOO_LARGE,
        &format!(
            "the image is larger than the maximum of {}",
            nanoflash::quantity::format(maximum)
        ),
    )
}

/// Tell the client to try again after about one run of the default time limit.
fn retry_after(response: &mut Response<ResponseBody>, after: Duration) {
    let seconds = after.as_secs().max(1).to_string();
    if let Ok(value) = HeaderValue::from_str(&seconds) {
        response.headers_mut().insert(header::RETRY_AFTER, value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes() {
        assert!(matches!(route("/health"), Some(Route::Health)));
        assert!(matches!(route("/targets"), Some(Route::Targets)));
        assert!(matches!(
            route("/targets/board-1/run"),
            Some(Route::Run("board-1"))
        ));
        assert!(route("/targets//run").is_none());
        assert!(route("/targets/a/b/run").is_none());
        assert!(route("/other").is_none());
    }

    #[test]
    fn image_names() {
        assert_eq!(image_name(b"\x7fELF\x01\x01\x01"), "image.elf");
        assert_eq!(image_name(b":10000000"), "image.hex");
        assert_eq!(image_name(b":1000"), "image.bin");
        assert_eq!(image_name(b"\x00\x00\x04\x20"), "image.bin");
    }
}
