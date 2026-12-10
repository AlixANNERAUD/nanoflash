//! The server: the accept loop, the state directory and the stop of the server.
//!
//! The server speaks HTTP/1.1 without TLS: a reverse proxy in front of it does TLS. The
//! addresses and their handlers are in `api`.

use crate::api;
use crate::configuration::{self, Configuration};
use crate::connection::WriteLimit;
use crate::job;
use crate::state::{Counter, State};
use crate::store::{self, Store};
use crate::worker::{self, TargetQueue};
use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::Instant;

/// How long the server waits before it accepts again after an error, such as too many open
/// files.
const ACCEPT_PAUSE: Duration = Duration::from_millis(200);

/// How long the server waits for its jobs and its connections to end when it stops.
const SHUTDOWN_TIME: Duration = Duration::from_secs(15);

// A job that the stop of the server stops ends before the server.
const _: () = assert!(job::SHUTDOWN_JOB_TIME.as_millis() < SHUTDOWN_TIME.as_millis());

/// Listen on the address of the configuration and serve requests until the process gets
/// `SIGINT` or `SIGTERM`. Then stop accepting, stop the jobs, and wait for them and for the
/// connections for at most [`SHUTDOWN_TIME`].
pub async fn serve(configuration: Configuration) -> Result<(), String> {
    // The lock is held until the server ends.
    // Before the lock and the listener: a document that cannot be made is a fault of the program.
    let document = api::document()?;
    let document = serde_json::to_vec(&document)
        .map_err(|error| format!("cannot write the OpenAPI document: {error}"))?;
    let (_lock, runs_directory) = prepare_state_directory(&configuration.state_directory)?;
    let listener = TcpListener::bind(configuration.listen)
        .await
        .map_err(|error| format!("cannot listen on {}: {error}", configuration.listen))?;
    let address = listener
        .local_addr()
        .map_err(|error| format!("cannot read the address of the server: {error}"))?;
    // The tests read the port from this line.
    println!("listening on http://{address}");
    let targets = configuration
        .targets
        .iter()
        .map(|target| {
            TargetQueue::new(
                &target.name,
                configuration.queue_length,
                configuration.queue_wait,
            )
        })
        .collect();
    let maximum_connections = configuration.maximum_connections;
    let connections = Arc::new(Semaphore::new(maximum_connections));
    let (stop, shutdown) = watch::channel(false);
    let running = Arc::new(Counter::default());
    let state = Arc::new(State {
        configuration,
        targets,
        store: Store::default(),
        runs_directory,
        shutdown,
        running: Arc::clone(&running),
        document: document.into(),
    });
    // The routes and their descriptions are built once: each connection gets a clone.
    let router = api::router(Arc::clone(&state));
    // One worker for each target: it owns the board.
    let workers: Vec<_> = (0..state.configuration.targets.len())
        .map(|index| worker::spawn(Arc::clone(&state), index))
        .collect();
    // One task deletes the finished runs that retention gives up.
    let sweeper = store::spawn_sweeper(Arc::clone(&state));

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
        tokio::spawn(connection(
            Arc::clone(&state),
            router.clone(),
            stream,
            peer,
            permit,
        ));
    }

    eprintln!("stopping: the server stops its jobs");
    drop(listener);
    let _ = stop.send(true);
    let end = Instant::now() + SHUTDOWN_TIME;
    // A worker ends after its run, and after it finished the queued runs. A connection ends
    // after the output of its run.
    while (running.count() > 0
        || workers.iter().any(|worker| !worker.is_finished())
        || !sweeper.is_finished()
        || connections.available_permits() < maximum_connections)
        && Instant::now() < end
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if running.count() > 0 {
        eprintln!("stopping: {} jobs did not end in time", running.count());
    }
    Ok(())
}

/// Serve the requests of one connection. The connection ends when the client closes it, when a
/// write to the client stays blocked for the client timeout, or when the server stops.
async fn connection(
    state: Arc<State>,
    router: Router,
    stream: TcpStream,
    peer: SocketAddr,
    _permit: OwnedSemaphorePermit,
) {
    let client_timeout = state.configuration.client_timeout;
    let service = TowerToHyperService::new(router);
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
/// server refuses it. Delete the runs that a stopped server left, and the jobs that an older
/// server left. Create the directory of the runs in it. Return the lock file and the directory of
/// the runs.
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
    // Runs do not survive a restart: a client that asks for a run of the old process gets 404. A
    // run of the old process that stays would hold the disk, and no task would delete it, so the
    // server refuses to start when it cannot delete the directory of the runs.
    let path = directory.join("runs");
    match std::fs::remove_dir_all(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(format!(
                "state-directory: cannot delete {}, which a stopped server left: {error}",
                path.display()
            ));
        }
    }
    // Older servers kept the images of their jobs in `jobs`. Nothing reads them: the failure of
    // their deletion goes to the log only.
    let path = directory.join("jobs");
    match std::fs::remove_dir_all(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("cannot delete {}: {error}", path.display()),
    }
    let runs = directory.join("runs");
    create(&runs)?;
    Ok((lock, runs))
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
