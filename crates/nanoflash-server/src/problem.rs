//! The errors of the HTTP interface.
//!
//! Every error has a type, a status and a message (the detail). The body of an error response is
//! a problem detail (RFC 9457) with `Content-Type: application/problem+json`. The member `error`
//! repeats `detail`: the released client reads `error`, so that the message of an error that it
//! does not know reaches its user.

use axum::body::Body;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use std::time::Duration;
use utoipa::ToSchema;

/// The address of the page that explains each type of error. The name of the type is the anchor.
const TYPE_BASE: &str = "https://alixanneraud.github.io/nanoflash/reference/test-server-api.html";

/// The cause of an error. One status can have several causes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProblemType {
    Unauthorized,
    ForbiddenTarget,
    UnknownTarget,
    BadParameter,
    ImageTooLarge,
    ImageTooSlow,
    EmptyImage,
    QueueFull,
    RunNotFound,
    RunFinished,
    RunNotRunning,
    InputTooLarge,
    InputFull,
    InputTooSlow,
    NotFound,
    MethodNotAllowed,
    ServerStopping,
    ServerFailure,
    ClientTooOld,
}

impl ProblemType {
    /// The name of the cause, as the reference page of the interface names it.
    pub fn slug(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::ForbiddenTarget => "forbidden-target",
            Self::UnknownTarget => "unknown-target",
            Self::BadParameter => "bad-parameter",
            Self::ImageTooLarge => "image-too-large",
            Self::ImageTooSlow => "image-too-slow",
            Self::EmptyImage => "empty-image",
            Self::QueueFull => "queue-full",
            Self::RunNotFound => "run-not-found",
            Self::RunNotRunning => "run-not-running",
            Self::RunFinished => "run-finished",
            Self::InputTooLarge => "input-too-large",
            Self::InputFull => "input-full",
            Self::InputTooSlow => "input-too-slow",
            Self::NotFound => "not-found",
            Self::MethodNotAllowed => "method-not-allowed",
            Self::ServerStopping => "server-stopping",
            Self::ServerFailure => "server-failure",
            Self::ClientTooOld => "client-too-old",
        }
    }

    pub fn status(self) -> StatusCode {
        match self {
            Self::Unauthorized => StatusCode::UNAUTHORIZED,
            Self::ForbiddenTarget => StatusCode::FORBIDDEN,
            Self::UnknownTarget | Self::RunNotFound | Self::NotFound => StatusCode::NOT_FOUND,
            Self::BadParameter | Self::EmptyImage => StatusCode::BAD_REQUEST,
            Self::ImageTooLarge | Self::InputTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::ImageTooSlow | Self::InputTooSlow => StatusCode::REQUEST_TIMEOUT,
            Self::QueueFull | Self::InputFull | Self::ServerStopping | Self::ServerFailure => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            Self::RunNotRunning | Self::RunFinished => StatusCode::CONFLICT,
            Self::MethodNotAllowed => StatusCode::METHOD_NOT_ALLOWED,
            Self::ClientTooOld => StatusCode::GONE,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Unauthorized => "The token is missing or unknown",
            Self::ForbiddenTarget => "The client cannot use the target",
            Self::UnknownTarget => "No target has this name",
            Self::BadParameter => "A parameter is not valid",
            Self::ImageTooLarge => "The image is too large",
            Self::ImageTooSlow => "The image did not arrive in time",
            Self::EmptyImage => "The request has no image",
            Self::QueueFull => "The queue of the target is full",
            Self::RunNotFound => "No run has this identifier",
            Self::RunNotRunning => "The run is not running",
            Self::RunFinished => "The run is finished",
            Self::InputTooLarge => "The input is too large",
            Self::InputFull => "The standard input of the command is full",
            Self::InputTooSlow => "The input did not arrive in time",
            Self::NotFound => "No such address",
            Self::MethodNotAllowed => "The method is not allowed",
            Self::ServerStopping => "The server is stopping",
            Self::ServerFailure => "The server failed",
            Self::ClientTooOld => "This client is too old for the server",
        }
    }
}

/// An error that a handler returns. It becomes a response.
#[derive(Debug)]
pub struct Problem {
    pub kind: ProblemType,
    /// The message: it names the target, the client and the values.
    pub detail: String,
    /// When the client can try again.
    pub retry_after: Option<Duration>,
    /// The bytes that a write took before it failed.
    pub written: Option<u64>,
}

impl Problem {
    pub fn new(kind: ProblemType, detail: impl Into<String>) -> Problem {
        Problem {
            kind,
            detail: detail.into(),
            retry_after: None,
            written: None,
        }
    }

    /// Tell the client to try again after `after`.
    pub fn retry_after(mut self, after: Duration) -> Problem {
        self.retry_after = Some(after);
        self
    }
}

/// The body of an error response: a problem detail (RFC 9457).
#[derive(Serialize, ToSchema)]
pub struct ProblemDetail {
    /// The address of the section of the reference page that describes the cause. The part after `#` names the cause.
    #[serde(rename = "type")]
    #[schema(format = "uri")]
    kind: String,
    /// A short name of the cause. It is the same for every problem of one type.
    title: &'static str,
    /// The HTTP status of the response.
    status: u16,
    /// The message for a person. It names the target, the client or the values.
    detail: String,
    /// The same text as `detail`. Clients of the first versions of the server read this member.
    error: String,
    /// Only for `input-full`: the number of bytes that the server wrote before the pipe stayed full.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 0)]
    written: Option<u64>,
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = self.kind.status();
        let body = serde_json::to_vec(&ProblemDetail {
            kind: format!("{TYPE_BASE}#{}", self.kind.slug()),
            title: self.kind.title(),
            status: status.as_u16(),
            detail: self.detail.clone(),
            error: self.detail,
            written: self.written,
        })
        .unwrap_or_default();
        let mut response = Response::new(Body::from(body));
        *response.status_mut() = status;
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if self.kind == ProblemType::Unauthorized {
            headers.insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        if let Some(after) = self.retry_after {
            headers.insert(
                header::RETRY_AFTER,
                HeaderValue::from(after.as_secs().max(1)),
            );
        }
        response
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every type of problem has the heading of its name on the reference page: the address in
    /// `type` ends with that name as an anchor.
    #[test]
    fn every_type_has_a_heading_on_the_reference_page() {
        const ALL: [ProblemType; 19] = [
            ProblemType::Unauthorized,
            ProblemType::ForbiddenTarget,
            ProblemType::UnknownTarget,
            ProblemType::BadParameter,
            ProblemType::ImageTooLarge,
            ProblemType::ImageTooSlow,
            ProblemType::EmptyImage,
            ProblemType::QueueFull,
            ProblemType::RunNotFound,
            ProblemType::RunFinished,
            ProblemType::RunNotRunning,
            ProblemType::InputTooLarge,
            ProblemType::InputFull,
            ProblemType::InputTooSlow,
            ProblemType::NotFound,
            ProblemType::MethodNotAllowed,
            ProblemType::ServerStopping,
            ProblemType::ServerFailure,
            ProblemType::ClientTooOld,
        ];
        let page = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/src/reference/test-server-api.md"
        ))
        .unwrap();
        let headings: Vec<&str> = page
            .lines()
            .filter_map(|line| line.strip_prefix("### "))
            .collect();
        // The anchor that mdBook gives a heading: lower case, spaces to `-`, the other
        // characters except letters, digits, `-` and `_` removed. A second heading with the same
        // anchor gets `-1`, so the anchor of each type must come from one heading only.
        let anchors: Vec<String> = page
            .lines()
            .filter(|line| line.starts_with('#'))
            .map(|line| {
                line.trim_start_matches('#')
                    .trim()
                    .chars()
                    .filter_map(|character| match character {
                        ' ' => Some('-'),
                        '-' | '_' => Some(character),
                        _ if character.is_alphanumeric() => Some(character.to_ascii_lowercase()),
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        for kind in ALL {
            assert!(
                headings.contains(&kind.slug()),
                "the reference page has no heading \"### {}\"",
                kind.slug()
            );
            let count = anchors
                .iter()
                .filter(|anchor| *anchor == kind.slug())
                .count();
            assert_eq!(count, 1, "{count} headings have the anchor {}", kind.slug());
            assert!(!kind.title().is_empty());
        }
        // This match has no wildcard arm, so a new type breaks it. Add the new type to `ALL`
        // too: the match does not check the list.
        for kind in ALL {
            match kind {
                ProblemType::Unauthorized
                | ProblemType::ForbiddenTarget
                | ProblemType::UnknownTarget
                | ProblemType::BadParameter
                | ProblemType::ImageTooLarge
                | ProblemType::ImageTooSlow
                | ProblemType::EmptyImage
                | ProblemType::QueueFull
                | ProblemType::RunNotFound
                | ProblemType::RunFinished
                | ProblemType::RunNotRunning
                | ProblemType::InputTooLarge
                | ProblemType::InputFull
                | ProblemType::InputTooSlow
                | ProblemType::NotFound
                | ProblemType::MethodNotAllowed
                | ProblemType::ServerStopping
                | ProblemType::ServerFailure
                | ProblemType::ClientTooOld => {}
            }
        }
    }
}
