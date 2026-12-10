//! The HTTP interface: the health of the server, the targets, and the runs with their output.
//!
//! The server speaks HTTP/1.1 without TLS: a reverse proxy in front of it does TLS. Every
//! address except `/health` needs `Authorization: Bearer <token>`.

pub mod caller;
pub mod extract;
pub mod runs;
pub mod targets;
pub mod upload;

use crate::problem::{Problem, ProblemType};
use crate::state::State;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use std::sync::Arc;

/// The router of the server, with its state.
pub fn router(state: Arc<State>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/targets", get(targets::list))
        // The upload checks its own limit, as it streams the image to a file.
        .route(
            "/targets/{name}/runs",
            post(targets::create).layer(DefaultBodyLimit::disable()),
        )
        .route("/runs", get(runs::list))
        .route("/runs/{identifier}", get(runs::get))
        .route("/runs/{identifier}/output", get(runs::output))
        .route("/runs/{identifier}/cancel", post(runs::cancel))
        .route("/runs/{identifier}/input", post(runs::input))
        // The interface of the first versions: it reads the body and answers 410.
        .route(
            "/targets/{name}/run",
            post(targets::gone).layer(DefaultBodyLimit::disable()),
        )
        .fallback(not_found)
        // After every route: it sets the fallback of the methods that a route does not take.
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}

async fn health() -> Response {
    let mut response = (StatusCode::OK, "ok").into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    response
}

async fn not_found() -> Problem {
    Problem::new(ProblemType::NotFound, "no such address")
}

async fn method_not_allowed() -> Problem {
    Problem::new(ProblemType::MethodNotAllowed, "method not allowed")
}
