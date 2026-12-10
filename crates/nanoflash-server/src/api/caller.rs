//! The client that a request names with its token.

use crate::authentication;
use crate::problem::{Problem, ProblemType};
use crate::state::State;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum_extra::TypedHeader;
use axum_extra::headers::Authorization;
use axum_extra::headers::authorization::Bearer;
use std::sync::Arc;

/// The client of the token of a request.
#[derive(Debug, Clone, Copy)]
pub struct Caller {
    /// The index of the client in `configuration.clients`.
    pub index: usize,
}

impl Caller {
    /// Whether the client may use the target at `target` in the configuration.
    pub fn may_use(&self, state: &State, target: usize) -> bool {
        state
            .configuration
            .clients
            .get(self.index)
            .is_some_and(|client| client.may_use(target))
    }
}

impl FromRequestParts<Arc<State>> for Caller {
    type Rejection = Problem;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<State>,
    ) -> Result<Self, Self::Rejection> {
        let unauthorized = |detail: &str| Problem::new(ProblemType::Unauthorized, detail);
        let header = Option::<TypedHeader<Authorization<Bearer>>>::from_request_parts(parts, state)
            .await
            .map_err(|_| unauthorized("the Authorization header must be \"Bearer <token>\""))?
            .ok_or_else(|| unauthorized("the request has no Authorization header"))?;
        let token = header.0.token();
        if token.is_empty() || token.bytes().any(|byte| byte.is_ascii_whitespace()) {
            return Err(unauthorized(
                "the Authorization header must be \"Bearer <token>\"",
            ));
        }
        let digest = authentication::digest(token.as_bytes());
        let clients = &state.configuration.clients;
        authentication::find(clients.iter().map(|client| client.token_sha256), &digest)
            .map(|index| Caller { index })
            .ok_or_else(|| unauthorized("unknown token"))
    }
}
