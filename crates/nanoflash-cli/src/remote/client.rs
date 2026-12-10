//! The HTTP client of the remote mode: one blocking request at a time.
//!
//! The client is the only code of the remote mode that depends on the feature `remote`. It
//! speaks HTTP and HTTPS. The TLS provider is ring: it compiles C and assembly, and it links no
//! system library, so the Linux binaries stay static. A server certificate must chain to one of
//! the root certificates that the `webpki-roots` crate holds.

use std::io::Read;
use std::time::Duration;

/// Whether this build of the command has the remote mode.
pub const AVAILABLE: bool = cfg!(feature = "remote");

/// How long the client waits for the connection to open.
// Only the client of the feature `remote` reads it.
#[cfg_attr(not(feature = "remote"), allow(dead_code))]
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
/// The longest time that the client keeps an idle connection for the next request. A proxy can
/// close an idle connection after 5 seconds, and a request sent on a connection that closes at
/// that moment fails: below that time, the next request opens a new connection instead.
#[cfg(feature = "remote")]
const IDLE_LIMIT: Duration = Duration::from_secs(4);

/// The method of a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One request.
// Only the client of the feature `remote` reads the members.
#[cfg_attr(not(feature = "remote"), allow(dead_code))]
pub struct Request<'a> {
    /// `GET` or `POST`.
    pub method: Method,
    /// The whole address, with its query.
    pub url: &'a str,
    /// The token that goes in the header `Authorization`.
    pub token: &'a str,
    /// The body of a `POST`, sent as `application/octet-stream`. A `POST` without a body sends an
    /// empty body. A `GET` sends none: the member is ignored.
    pub body: Option<&'a [u8]>,
    /// The media type that goes in the header `Accept`.
    pub accept: &'static str,
    /// The longest time of the whole exchange: the connection, the request and the response,
    /// body included. A response that streams longer is cut.
    pub limit: Duration,
}

/// The response, as soon as its head is read. The body is read later.
pub struct Response {
    /// The status code.
    pub status: u16,
    /// The header `Retry-After`, as the server wrote it.
    pub retry_after: Option<String>,
    /// The header `Location`, as the server wrote it.
    pub location: Option<String>,
    /// The body, as the server sends it.
    pub body: Box<dyn Read>,
}

/// A client for one server. It keeps its connections between requests, so a series of requests
/// pays the TCP and TLS handshake once.
///
/// The client takes the use of a proxy from the address that `new` gets: see `agent`. A request
/// to an address of the other kind (`http://` or `https://`) is refused, so that a request in
/// clear never goes through a proxy that was meant for a TLS tunnel.
#[cfg(feature = "remote")]
pub struct Client {
    agent: ureq::Agent,
    secure: bool,
}

#[cfg(feature = "remote")]
impl Client {
    /// The client for the server at `url`.
    pub fn new(url: &str) -> Client {
        Client {
            agent: agent(url),
            secure: is_secure(url),
        }
    }

    /// Sends `request`. An error is the text of a failure to connect, to send or to read the head
    /// of the response. A status of any value is a response, not an error. `Request::limit`
    /// bounds this request only.
    pub fn send(&self, request: &Request<'_>) -> Result<Response, String> {
        if is_secure(request.url) != self.secure {
            return Err("the request has another scheme than the client".to_string());
        }
        let response = match request.method {
            Method::Post => self
                .agent
                .post(request.url)
                .config()
                .timeout_global(Some(request.limit))
                .build()
                .header("Authorization", format!("Bearer {}", request.token))
                .header("Accept", request.accept)
                .content_type("application/octet-stream")
                .send(request.body.unwrap_or_default()),
            Method::Get => self
                .agent
                .get(request.url)
                .config()
                .timeout_global(Some(request.limit))
                .build()
                .header("Authorization", format!("Bearer {}", request.token))
                .header("Accept", request.accept)
                .call(),
        }
        .map_err(|error| error.to_string())?;
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|value| value.to_str().ok())
                .map(String::from)
        };
        Ok(Response {
            status: response.status().as_u16(),
            retry_after: header("retry-after"),
            location: header("location"),
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

/// Sends `request` with a client that lives for this request only.
#[cfg(feature = "remote")]
pub fn send(request: &Request<'_>) -> Result<Response, String> {
    Client::new(request.url).send(request)
}

/// Whether `url` is an `https://` address.
#[cfg(feature = "remote")]
fn is_secure(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// The agent: it follows no redirect, because a redirect of a request that has a body and a
/// token is for the user to decide, and it does not take a status as an error. It has no time
/// limit of its own: each request sets its limit.
///
/// The agent uses the proxy of the environment (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and
/// `NO_PROXY`) for an `https://` address only. The proxy opens a tunnel and sees nothing of the
/// token. For an `http://` address, a proxy would read the token and the image in clear, so
/// the agent connects to the server directly.
#[cfg(feature = "remote")]
fn agent(url: &str) -> ureq::Agent {
    use std::sync::Arc;
    use ureq::tls::{TlsConfig, TlsProvider};

    // rustls marks this function as deprecated, because the provider has no post-quantum key
    // exchange. The server of the remote mode is not a public service and the token travels in
    // a TLS session, so the classic key exchange is enough. The other constructor of the ring
    // provider does not exist: its parts are private.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(Arc::new(provider))
        .build();
    let builder = ureq::Agent::config_builder();
    let builder = if is_secure(url) {
        builder
    } else {
        builder.proxy(None)
    };
    let configuration = builder
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(CONNECT_LIMIT))
        .max_idle_age(IDLE_LIMIT)
        .user_agent(concat!("nanoflash/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build();
    configuration.into()
}

/// Without the feature `remote`, no request is sent: the command refuses `--remote` before it
/// comes here.
#[cfg(not(feature = "remote"))]
pub struct Client;

#[cfg(not(feature = "remote"))]
impl Client {
    pub fn new(_url: &str) -> Client {
        Client
    }

    pub fn send(&self, _request: &Request<'_>) -> Result<Response, String> {
        Err("this build of nanoflash has no remote mode".to_string())
    }
}

#[cfg(not(feature = "remote"))]
pub fn send(request: &Request<'_>) -> Result<Response, String> {
    Client::new(request.url).send(request)
}

#[cfg(all(test, feature = "remote"))]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A server on the loopback address that answers `204` to every request and counts the
    /// connections that it accepted. It stops when it is dropped.
    struct Counting {
        address: String,
        connections: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Counting {
        fn start() -> Counting {
            let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port is free");
            listener
                .set_nonblocking(true)
                .expect("the listener can be non-blocking");
            let address = format!("http://{}", listener.local_addr().expect("a local address"));
            let connections = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (counted, stopped) = (Arc::clone(&connections), Arc::clone(&stop));
            let thread = std::thread::spawn(move || {
                while !stopped.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            counted.fetch_add(1, Ordering::SeqCst);
                            std::thread::spawn(move || serve(stream));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(5)),
                    }
                }
            });
            Counting {
                address,
                connections,
                stop,
                thread: Some(thread),
            }
        }
    }

    impl Drop for Counting {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    /// Answers each request of one connection with `204`, until the client closes it.
    fn serve(stream: std::net::TcpStream) {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        loop {
            let mut length = 0_usize;
            let mut first = true;
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
                if line == "\r\n" {
                    break;
                }
                if !first
                    && let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap_or(0);
                }
                first = false;
            }
            let mut body = vec![0_u8; length];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            if writer
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .is_err()
            {
                return;
            }
        }
    }

    fn post<'a>(address: &'a str, body: &'a [u8]) -> Request<'a> {
        Request {
            method: Method::Post,
            url: address,
            token: "t",
            body: Some(body),
            accept: "application/json",
            limit: Duration::from_secs(5),
        }
    }

    #[test]
    fn the_requests_of_one_client_share_a_connection() {
        let server = Counting::start();
        let client = Client::new(&server.address);
        for _ in 0..3 {
            let response = client
                .send(&post(&server.address, b"one line\n"))
                .expect("the server answers");
            assert_eq!(response.status, 204);
        }
        assert_eq!(server.connections.load(Ordering::SeqCst), 1);
        // A request that is sent alone opens its own connection.
        send(&post(&server.address, b"one line\n")).expect("the server answers");
        assert_eq!(server.connections.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn the_limit_of_a_request_is_its_own() {
        // The listener takes the connection and never answers.
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port is free");
        let address = format!("http://{}", listener.local_addr().expect("a local address"));
        let client = Client::new(&address);
        let started = std::time::Instant::now();
        let request = Request {
            limit: Duration::from_millis(300),
            ..post(&address, b"x")
        };
        assert!(client.send(&request).is_err());
        assert!(started.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_client_refuses_the_other_kind_of_address() {
        let client = Client::new("http://127.0.0.1:1");
        let error = client
            .send(&post("https://127.0.0.1:1", b"x"))
            .err()
            .expect("the scheme differs");
        assert!(error.contains("another scheme"), "{error}");
    }
}
