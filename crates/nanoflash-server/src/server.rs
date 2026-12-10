//! The server: the accept loop, the state directory and the stop of the server.
//!
//! The server speaks HTTP/1.1 without TLS: a reverse proxy in front of it does TLS. The
//! addresses and their handlers are in `api`.

use crate::api;
use crate::api::targets::JOB_PREFIX;
use crate::configuration::{self, Configuration};
use crate::connection::WriteLimit;
use crate::job;
use crate::queue::Queue;
use axum::Extension;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::Instant;

/// How long the server waits before it accepts again after an error, such as too many open
/// files.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// How long the server waits for its jobs and its connections to end when it stops.
const SHUTDOWN_TIME: Duration = Duration::from_secs(15);

// A job that the stop of the server stops ends before the server.
const _: () = assert!(job::SHUTDOWN_JOB_TIME.as_millis() < SHUTDOWN_TIME.as_millis());

/// The configuration, the queue of each target and what the server needs to stop.
pub struct State {
    pub configuration: Configuration,
    /// The queue of each target, at the index of the target in the configuration.
    pub queues: Vec<Queue>,
    /// The directory of the jobs, below the state directory.
    pub jobs_directory: PathBuf,
    /// Becomes `true` when the server stops.
    pub shutdown: watch::Receiver<bool>,
    /// The jobs that run, so that the server waits for them when it stops.
    pub running: Arc<Counter>,
}

/// A number of running tasks.
#[derive(Default)]
pub struct Counter(AtomicUsize);

/// One running task of a [`Counter`].
pub struct Running(Arc<Counter>);

impl Counter {
    pub fn enter(self: &Arc<Self>) -> Running {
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

/// A request extension that a job uses to close the connection of its client.
#[derive(Clone)]
pub struct ConnectionAbort(pub Arc<Notify>);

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
    let router =
        api::router(Arc::clone(&state)).layer(Extension(ConnectionAbort(Arc::clone(&abort))));
    let service = TowerToHyperService::new(router);
    let client_timeout = state.configuration.client_timeout;
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(client_timeout)
        .serve_connection(
            TokioIo::new(WriteLimit::new(stream, client_timeout)),
            service,
        );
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
    if let Some(Err(error)) = result {
        if timed_out(&error) {
            eprintln!("connection from {peer}: closed, the client stopped reading");
        } else if !error.is_incomplete_message() {
            eprintln!("connection from {peer}: {error}");
        }
    }
}

/// Whether `error` comes from a write to the client that stayed blocked for the client timeout.
fn timed_out(error: &(dyn Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(error) = source {
        if let Some(error) = error.downcast_ref::<std::io::Error>()
            && error.kind() == std::io::ErrorKind::TimedOut
        {
            return true;
        }
        source = error.source();
    }
    false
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

pub fn far_future() -> Instant {
    Instant::now() + configuration::MAXIMUM_DURATION
}
