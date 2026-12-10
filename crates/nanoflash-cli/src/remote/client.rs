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

/// Sends `request`. An error is the text of a failure to connect, to send or to read the head
/// of the response. A status of any value is a response, not an error.
#[cfg(feature = "remote")]
pub fn send(request: &Request<'_>) -> Result<Response, String> {
    let agent = agent(request.url, request.limit);
    let response = match request.method {
        Method::Post => agent
            .post(request.url)
            .header("Authorization", format!("Bearer {}", request.token))
            .header("Accept", request.accept)
            .content_type("application/octet-stream")
            .send(request.body.unwrap_or_default()),
        Method::Get => agent
            .get(request.url)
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

/// Whether `url` is an `https://` address.
#[cfg(feature = "remote")]
fn is_secure(url: &str) -> bool {
    url.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

/// The agent: it follows no redirect, because a redirect of a request that has a body and a
/// token is for the user to decide, and it does not take a status as an error.
///
/// The agent uses the proxy of the environment (`ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and
/// `NO_PROXY`) for an `https://` address only. The proxy opens a tunnel and sees nothing of the
/// token. For an `http://` address, a proxy would read the token and the image in clear, so
/// the agent connects to the server directly.
#[cfg(feature = "remote")]
fn agent(url: &str, limit: Duration) -> ureq::Agent {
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
        .timeout_global(Some(limit))
        .user_agent(concat!("nanoflash/", env!("CARGO_PKG_VERSION")))
        .tls_config(tls)
        .build();
    configuration.into()
}

/// Without the feature `remote`, no request is sent: the command refuses `--remote` before it
/// comes here.
#[cfg(not(feature = "remote"))]
pub fn send(_request: &Request<'_>) -> Result<Response, String> {
    Err("this build of nanoflash has no remote mode".to_string())
}
