//! The configuration file of the server: its fields, their defaults and their checks.
//!
//! The server reads the file once at start-up. Every check runs before the server listens, and
//! every error names the field.

use crate::authentication::{self, Digest};
use crate::store::FINISHED_RUN_COST;
use nanoflash::manifest::Manifest;
use nanoflash::quantity;
use serde::Deserialize;
use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The longest duration that the configuration and a request accept: one week. It keeps every
/// deadline far from the limits of the clock.
pub const MAXIMUM_DURATION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// A configuration that the server can use: every field checked, every path absolute.
#[derive(Debug)]
pub struct Configuration {
    /// The address and port to listen on.
    pub listen: SocketAddr,
    /// The `nanoflash` command to run.
    pub command: PathBuf,
    /// The directory of the runs: their images, the temporary files of their commands and their
    /// output.
    pub state_directory: PathBuf,
    /// The largest image a request can send, in bytes.
    pub maximum_image_size: u64,
    /// The largest output of one run, in bytes. Past it, the server stops the command.
    pub maximum_output_size: u64,
    /// How long a finished run and its output stay after the end of the run.
    pub run_retention: Duration,
    /// The largest total output of the finished runs, in bytes. Past it, the oldest finished
    /// runs go first.
    pub run_storage_size: u64,
    /// The time limit of the monitor phase when the request gives none.
    pub default_timeout: Duration,
    /// The largest time limit of the monitor phase that a request can get.
    pub maximum_timeout: Duration,
    /// The time the server adds to the time limit for the flash, before it stops the command.
    pub flash_allowance: Duration,
    /// The number of runs that each target holds before they start, with the uploads in progress.
    pub queue_length: usize,
    /// How long a request can take to send its image, and how long a run can stay queued,
    /// counted from the moment when its image is complete.
    pub queue_wait: Duration,
    /// How long the recovery command of a target can run.
    pub recover_timeout: Duration,
    /// How long a client can stay silent: before the end of the header of its request, between
    /// two parts of its image, for the whole body of an input request, or without reading a
    /// response.
    pub client_timeout: Duration,
    /// The number of connections the server serves at the same time.
    pub maximum_connections: usize,
    /// The boards.
    pub targets: Vec<Target>,
    /// The clients and their tokens.
    pub clients: Vec<Client>,
}

/// A board that the server runs images on.
#[derive(Debug)]
pub struct Target {
    /// The name in the address `/targets/{name}/runs`.
    pub name: String,
    /// The board manifest, absolute.
    pub manifest: PathBuf,
    /// The board of the manifest, when it has several.
    pub board: Option<String>,
    /// The serial port of the board.
    pub port: String,
    /// The command that recovers the board, as a program and its arguments.
    pub recover: Vec<String>,
}

/// A client of the server.
#[derive(Debug)]
pub struct Client {
    /// The name of the client, for the log.
    pub name: String,
    /// The SHA-256 digest of the token of the client.
    pub token_sha256: Digest,
    /// The targets the client can use.
    pub access: Access,
}

/// The targets a client can use.
#[derive(Debug, PartialEq, Eq)]
pub enum Access {
    /// Every target (`["*"]`).
    All,
    /// The targets at these indexes of [`Configuration::targets`].
    Only(Vec<usize>),
}

impl Client {
    /// Whether the client can use the target at `index` of [`Configuration::targets`].
    pub fn may_use(&self, index: usize) -> bool {
        match &self.access {
            Access::All => true,
            Access::Only(indexes) => indexes.contains(&index),
        }
    }
}

/// A configuration that cannot be used. The message names the file and the field.
#[derive(Debug)]
pub struct ConfigurationError(pub String);

impl fmt::Display for ConfigurationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawConfiguration {
    listen: String,
    command: Option<String>,
    state_directory: Option<PathBuf>,
    maximum_image_size: Option<String>,
    maximum_output_size: Option<String>,
    run_retention: Option<String>,
    run_storage_size: Option<String>,
    default_timeout: Option<String>,
    maximum_timeout: Option<String>,
    flash_allowance: Option<String>,
    queue_length: Option<u64>,
    queue_wait: Option<String>,
    recover_timeout: Option<String>,
    client_timeout: Option<String>,
    maximum_connections: Option<u64>,
    #[serde(default, rename = "target")]
    targets: Vec<RawTarget>,
    #[serde(default, rename = "client")]
    clients: Vec<RawClient>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawTarget {
    name: String,
    manifest: PathBuf,
    board: Option<String>,
    port: String,
    recover: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
struct RawClient {
    name: String,
    token_sha256: String,
    targets: Vec<String>,
}

/// Read and check the configuration file at `path`.
pub fn load(path: &Path) -> Result<Configuration, ConfigurationError> {
    let path = std::path::absolute(path).map_err(|error| {
        ConfigurationError(format!(
            "cannot find the configuration {}: {error}",
            path.display()
        ))
    })?;
    let text = std::fs::read_to_string(&path)
        .map_err(|error| ConfigurationError(format!("cannot read {}: {error}", path.display())))?;
    let base = path.parent().unwrap_or(Path::new("/"));
    parse(&text, base).map_err(|error| ConfigurationError(format!("{}: {error}", path.display())))
}

/// Check the configuration `text`. Relative paths in it are relative to `base`.
pub fn parse(text: &str, base: &Path) -> Result<Configuration, ConfigurationError> {
    let raw: RawConfiguration =
        toml::from_str(text).map_err(|error| ConfigurationError(error.to_string()))?;
    let error = |message: String| ConfigurationError(message);

    let listen = raw.listen.parse::<SocketAddr>().map_err(|parse_error| {
        error(format!(
            "listen: \"{}\" is not an address and a port such as \"127.0.0.1:8080\": {parse_error}",
            raw.listen
        ))
    })?;

    let command = match raw.command {
        None => PathBuf::from("nanoflash"),
        Some(command) if command.is_empty() => {
            return Err(error("command: the command is empty".to_string()));
        }
        // A bare name is looked up in PATH; a path is relative to the configuration file.
        Some(command) if !command.contains('/') => PathBuf::from(command),
        Some(command) => base.join(command),
    };

    let state_directory = match raw.state_directory {
        Some(directory) => base.join(directory),
        None => default_state_directory().ok_or_else(|| {
            error(
                "state-directory: no default (STATE_DIRECTORY, XDG_STATE_HOME and HOME are not set): set the field"
                    .to_string(),
            )
        })?,
    };

    let maximum_image_size = size_field("maximum-image-size", raw.maximum_image_size, "16 MiB")?;

    let maximum_output_size = size_field("maximum-output-size", raw.maximum_output_size, "32 MiB")?;
    let run_retention = duration_field("run-retention", raw.run_retention, "1h", false)?;
    let run_storage_size = size_field("run-storage-size", raw.run_storage_size, "1 GiB")?;
    // The sweep deletes the oldest finished runs past `run-storage-size`, and counts a fixed cost
    // for each run besides its output. A run of the largest output must fit, or it would go when
    // it ends, before a client reads it.
    if run_storage_size < maximum_output_size.saturating_add(FINISHED_RUN_COST) {
        return Err(error(format!(
            "run-storage-size: {run_storage_size} bytes is smaller than maximum-output-size ({maximum_output_size} bytes) plus {FINISHED_RUN_COST} bytes for the files of a run"
        )));
    }

    let default_timeout = duration_field("default-timeout", raw.default_timeout, "60s", false)?;
    let maximum_timeout = duration_field("maximum-timeout", raw.maximum_timeout, "10m", false)?;
    if default_timeout > maximum_timeout {
        return Err(error(format!(
            "default-timeout: {} is longer than maximum-timeout ({})",
            format_duration(default_timeout),
            format_duration(maximum_timeout)
        )));
    }
    let flash_allowance = duration_field("flash-allowance", raw.flash_allowance, "5m", true)?;
    let queue_wait = duration_field("queue-wait", raw.queue_wait, "15m", false)?;
    let recover_timeout = duration_field("recover-timeout", raw.recover_timeout, "60s", false)?;
    let client_timeout = duration_field("client-timeout", raw.client_timeout, "30s", false)?;

    let queue_length = raw.queue_length.unwrap_or(8);
    let queue_length = usize::try_from(queue_length)
        .ok()
        .filter(|length| (1..=1024).contains(length))
        .ok_or_else(|| {
            error(format!(
                "queue-length: {queue_length} is not between 1 and 1024"
            ))
        })?;

    let maximum_connections = raw.maximum_connections.unwrap_or(256);
    let maximum_connections = usize::try_from(maximum_connections)
        .ok()
        .filter(|maximum| (1..=65536).contains(maximum))
        .ok_or_else(|| {
            error(format!(
                "maximum-connections: {maximum_connections} is not between 1 and 65536"
            ))
        })?;

    if raw.targets.is_empty() {
        return Err(error(
            "target: the configuration has no [[target]]".to_string(),
        ));
    }
    let mut targets: Vec<Target> = Vec::with_capacity(raw.targets.len());
    for (index, target) in raw.targets.into_iter().enumerate() {
        let field = format!("target[{index}]");
        check_name(&format!("{field}.name"), &target.name)?;
        if targets.iter().any(|other| other.name == target.name) {
            return Err(error(format!(
                "{field}.name: two targets are named \"{}\"",
                target.name
            )));
        }
        let manifest = base.join(&target.manifest);
        check_manifest(
            &format!("{field}.manifest"),
            &manifest,
            target.board.as_deref(),
        )?;
        if target.port.is_empty() {
            return Err(error(format!("{field}.port: the port is empty")));
        }
        let recover = target.recover.unwrap_or_default();
        if recover.first().is_some_and(String::is_empty) {
            return Err(error(format!("{field}.recover: the program is empty")));
        }
        targets.push(Target {
            name: target.name,
            manifest,
            board: target.board,
            port: target.port,
            recover,
        });
    }

    let mut clients: Vec<Client> = Vec::with_capacity(raw.clients.len());
    for (index, client) in raw.clients.into_iter().enumerate() {
        let field = format!("client[{index}]");
        check_name(&format!("{field}.name"), &client.name)?;
        if clients.iter().any(|other| other.name == client.name) {
            return Err(error(format!(
                "{field}.name: two clients are named \"{}\"",
                client.name
            )));
        }
        let token_sha256 = authentication::parse_digest(&client.token_sha256).ok_or_else(|| {
            error(format!(
                "{field}.token-sha256: expected 64 hexadecimal characters, the output of nanoflash-server hash-token"
            ))
        })?;
        if clients
            .iter()
            .any(|other| other.token_sha256 == token_sha256)
        {
            return Err(error(format!(
                "{field}.token-sha256: another client has the same token"
            )));
        }
        let access = if client.targets.iter().any(|name| name == "*") {
            if client.targets.len() != 1 {
                return Err(error(format!(
                    "{field}.targets: \"*\" gives every target, and must be alone"
                )));
            }
            Access::All
        } else {
            let mut indexes = Vec::with_capacity(client.targets.len());
            for name in &client.targets {
                let position = targets
                    .iter()
                    .position(|target| &target.name == name)
                    .ok_or_else(|| {
                        error(format!("{field}.targets: no target is named \"{name}\""))
                    })?;
                indexes.push(position);
            }
            Access::Only(indexes)
        };
        clients.push(Client {
            name: client.name,
            token_sha256,
            access,
        });
    }

    Ok(Configuration {
        listen,
        command,
        state_directory,
        maximum_image_size,
        maximum_output_size,
        run_retention,
        run_storage_size,
        default_timeout,
        maximum_timeout,
        flash_allowance,
        queue_length,
        queue_wait,
        recover_timeout,
        client_timeout,
        maximum_connections,
        targets,
        clients,
    })
}

/// Parse a duration such as `30s`, `500ms`, `10m` or `1h 30m`.
pub fn parse_duration(text: &str) -> Result<Duration, String> {
    let expected = "is not a duration such as \"30s\", \"10m\" or \"1h 30m\"";
    let signed: jiff::SignedDuration = text
        .trim()
        .parse()
        .map_err(|error| format!("\"{text}\" {expected}: {error}"))?;
    let duration =
        Duration::try_from(signed).map_err(|_| format!("\"{text}\" is a negative duration"))?;
    if duration > MAXIMUM_DURATION {
        return Err(format!("\"{text}\" is longer than one week"));
    }
    Ok(duration)
}

/// Write a duration as `1h 30m`.
pub fn format_duration(duration: Duration) -> String {
    match jiff::SignedDuration::try_from(duration) {
        Ok(signed) => format!("{signed:#}"),
        Err(_) => format!("{}s", duration.as_secs()),
    }
}

fn duration_field(
    field: &str,
    value: Option<String>,
    default: &str,
    zero_allowed: bool,
) -> Result<Duration, ConfigurationError> {
    let text = value.as_deref().unwrap_or(default);
    let duration = parse_duration(text)
        .map_err(|message| ConfigurationError(format!("{field}: {message}")))?;
    if !zero_allowed && duration.is_zero() {
        return Err(ConfigurationError(format!(
            "{field}: the duration must be more than zero"
        )));
    }
    Ok(duration)
}

/// A size of the layout files (`4096`, `512 KiB`) that is more than zero.
fn size_field(
    field: &str,
    value: Option<String>,
    default: &str,
) -> Result<u64, ConfigurationError> {
    let text = value.as_deref().unwrap_or(default);
    let size = quantity::parse(text)
        .map_err(|message| ConfigurationError(format!("{field}: {message}")))?;
    if size == 0 {
        return Err(ConfigurationError(format!(
            "{field}: the size must be more than zero"
        )));
    }
    Ok(size)
}

/// Names appear in addresses and in the log: letters, digits, `.`, `_` and `-` only.
fn check_name(field: &str, name: &str) -> Result<(), ConfigurationError> {
    let allowed = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-');
    if name.is_empty() || name == "." || name == ".." || !name.bytes().all(allowed) {
        return Err(ConfigurationError(format!(
            "{field}: \"{name}\" is not a name: use letters, digits, '.', '_' and '-'"
        )));
    }
    Ok(())
}

/// The manifest must be a readable board manifest, and name `board` when it is set.
fn check_manifest(
    field: &str,
    manifest: &Path,
    board: Option<&str>,
) -> Result<(), ConfigurationError> {
    let text = std::fs::read_to_string(manifest).map_err(|error| {
        ConfigurationError(format!(
            "{field}: cannot read {}: {error}",
            manifest.display()
        ))
    })?;
    let parsed = Manifest::parse(&text).map_err(|error| {
        ConfigurationError(format!(
            "{field}: {} is not a board manifest: {error}",
            manifest.display()
        ))
    })?;
    if let Some(board) = board
        && !parsed.boards.iter().any(|known| known.identifier == board)
    {
        let known: Vec<&str> = parsed
            .boards
            .iter()
            .map(|known| known.identifier.as_str())
            .collect();
        return Err(ConfigurationError(format!(
            "{}: {} has no board \"{board}\" (it has: {})",
            field.replace(".manifest", ".board"),
            manifest.display(),
            known.join(", ")
        )));
    }
    Ok(())
}

/// The state directory when the configuration names none: the one systemd gives
/// (`StateDirectory=`), else `$XDG_STATE_HOME/nanoflash-server`, else
/// `$HOME/.local/state/nanoflash-server`.
fn default_state_directory() -> Option<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(directories) = set("STATE_DIRECTORY") {
        // systemd separates several directories with ':'. The first one is used.
        let directories = directories.to_string_lossy().into_owned();
        let first = directories.split(':').next().unwrap_or_default();
        if !first.is_empty() {
            return Some(PathBuf::from(first));
        }
    }
    if let Some(state) = set("XDG_STATE_HOME") {
        return Some(PathBuf::from(state).join("nanoflash-server"));
    }
    set("HOME").map(|home| PathBuf::from(home).join(".local/state/nanoflash-server"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b";

    /// The board manifests of the tests of the library: the base of the relative paths. The tests
    /// only read them.
    fn base() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../nanoflash/tests/boards")
    }

    fn minimal(extra: &str) -> String {
        format!(
            "listen = \"127.0.0.1:0\"\nstate-directory = \"state\"\n{extra}\n[[target]]\nname = \"board-1\"\nmanifest = \"nano33ble.toml\"\nport = \"/dev/null\"\n\n[[client]]\nname = \"ci\"\ntoken-sha256 = \"{DIGEST}\"\ntargets = [\"board-1\"]\n"
        )
    }

    fn error_of(text: &str) -> String {
        parse(text, &base()).unwrap_err().0
    }

    #[test]
    fn defaults() {
        let configuration = parse(&minimal(""), &base()).unwrap();
        assert_eq!(configuration.command, PathBuf::from("nanoflash"));
        assert_eq!(configuration.maximum_image_size, 16 << 20);
        assert_eq!(configuration.maximum_output_size, 32 << 20);
        assert_eq!(configuration.run_retention, Duration::from_secs(3600));
        assert_eq!(configuration.run_storage_size, 1 << 30);
        assert_eq!(configuration.default_timeout, Duration::from_secs(60));
        assert_eq!(configuration.maximum_timeout, Duration::from_secs(600));
        assert_eq!(configuration.flash_allowance, Duration::from_secs(300));
        assert_eq!(configuration.queue_length, 8);
        assert_eq!(configuration.queue_wait, Duration::from_secs(900));
        assert_eq!(configuration.client_timeout, Duration::from_secs(30));
        assert_eq!(configuration.maximum_connections, 256);
        assert_eq!(configuration.state_directory, base().join("state"));
        assert_eq!(
            configuration.targets[0].manifest,
            base().join("nano33ble.toml")
        );
        assert_eq!(configuration.clients[0].access, Access::Only(vec![0]));
    }

    #[test]
    fn unknown_field() {
        assert!(error_of(&minimal("colour = \"blue\"")).contains("unknown field `colour`"));
    }

    #[test]
    fn duplicate_names() {
        let text = format!(
            "{}\n[[target]]\nname = \"board-1\"\nmanifest = \"nano33ble.toml\"\nport = \"/dev/null\"\n",
            minimal("")
        );
        assert!(error_of(&text).contains("target[1].name: two targets are named \"board-1\""));
        let text = format!(
            "{}\n[[client]]\nname = \"ci\"\ntoken-sha256 = \"{}\"\ntargets = [\"*\"]\n",
            minimal(""),
            DIGEST.replace('2', "3")
        );
        assert!(error_of(&text).contains("client[1].name: two clients are named \"ci\""));
    }

    #[test]
    fn bad_digest() {
        let text = minimal("").replace(DIGEST, "abc");
        assert!(error_of(&text).contains("client[0].token-sha256"));
    }

    #[test]
    fn unknown_target_of_a_client() {
        let text = minimal("").replace("targets = [\"board-1\"]", "targets = [\"board-9\"]");
        assert!(error_of(&text).contains("client[0].targets: no target is named \"board-9\""));
    }

    #[test]
    fn missing_manifest() {
        let text = minimal("").replace(
            "manifest = \"nano33ble.toml\"",
            "manifest = \"missing.toml\"",
        );
        assert!(error_of(&text).contains("target[0].manifest: cannot read"));
    }

    #[test]
    fn unknown_board() {
        let text = minimal("").replace("port =", "board = \"three\"\nport =");
        assert!(error_of(&text).contains("target[0].board:"));
        let text = minimal("").replace("port =", "board = \"arduino-nano-33-ble\"\nport =");
        assert!(parse(&text, &base()).is_ok());
    }

    #[test]
    fn bad_values() {
        assert!(error_of(&minimal("queue-length = 0")).contains("queue-length"));
        assert!(error_of(&minimal("maximum-connections = 0")).contains("maximum-connections"));
        assert!(error_of(&minimal("client-timeout = \"0s\"")).contains("client-timeout"));
        assert!(error_of(&minimal("default-timeout = \"20m\"")).contains("default-timeout"));
        assert!(error_of(&minimal("queue-wait = \"soon\"")).contains("queue-wait"));
        assert!(error_of(&minimal("maximum-image-size = \"big\"")).contains("maximum-image-size"));
        assert!(error_of(&minimal("maximum-output-size = \"0\"")).contains("maximum-output-size"));
        assert!(error_of(&minimal("run-retention = \"0s\"")).contains("run-retention"));
        assert!(error_of(&minimal("run-storage-size = \"big\"")).contains("run-storage-size"));
        // The storage cannot hold the largest run: the sweep would delete it when it ends.
        let message = error_of(&minimal(
            "maximum-output-size = \"2 MiB\"\nrun-storage-size = \"1 MiB\"",
        ));
        assert!(message.contains("run-storage-size"), "{message}");
        assert!(message.contains("1048576"), "{message}");
        assert!(message.contains("2097152"), "{message}");
        assert!(message.contains("maximum-output-size"), "{message}");
        // A finished run also costs `FINISHED_RUN_COST` bytes: the same size is not enough.
        let message = error_of(&minimal(
            "maximum-output-size = \"1 MiB\"\nrun-storage-size = \"1 MiB\"",
        ));
        assert!(message.contains("run-storage-size"), "{message}");
        assert!(message.contains("4096"), "{message}");
        let text = minimal(&format!(
            "maximum-output-size = \"1 MiB\"\nrun-storage-size = \"{}\"",
            (1 << 20) + FINISHED_RUN_COST
        ));
        assert!(parse(&text, &base()).is_ok());
        assert!(
            error_of(&minimal("").replace("listen = \"127.0.0.1:0\"", "listen = \"here\""))
                .contains("listen")
        );
        assert!(
            error_of(&minimal("").replace("name = \"board-1\"", "name = \"a/b\""))
                .contains("target[0].name")
        );
    }

    #[test]
    fn wildcard_access() {
        let text = minimal("").replace("targets = [\"board-1\"]", "targets = [\"*\"]");
        let configuration = parse(&text, &base()).unwrap();
        assert_eq!(configuration.clients[0].access, Access::All);
        let text = minimal("").replace("targets = [\"board-1\"]", "targets = [\"*\", \"board-1\"]");
        assert!(error_of(&text).contains("must be alone"));
    }
}
