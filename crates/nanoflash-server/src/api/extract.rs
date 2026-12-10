//! The extractors of the handlers. A request that an extractor refuses gets a problem detail,
//! not the text that axum writes.

use crate::problem::{Problem, ProblemType};
use axum::extract::{FromRequestParts, Path};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

/// The query of a request. A query that does not fit `T` is a `bad-parameter` problem with the
/// text of the rejection.
pub struct Query<T>(pub T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequestParts<S> for Query<T> {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        axum_extra::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum_extra::extract::Query(query)| Query(query))
            .map_err(|rejection| Problem::new(ProblemType::BadParameter, rejection.body_text()))
    }
}

/// The name of the target in the path. A name that is not valid text names no target.
pub struct TargetName(pub String);

impl<S: Send + Sync> FromRequestParts<S> for TargetName {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(name)| TargetName(name))
            .map_err(|_| {
                Problem::new(
                    ProblemType::UnknownTarget,
                    "the name of the target is not valid UTF-8 text",
                )
            })
    }
}

/// The identifier of the run in the path, as text: [`super::runs::run_of`] parses it. Text that is
/// not valid UTF-8 is the identifier of no run.
pub struct RunIdentifier(pub String);

impl<S: Send + Sync> FromRequestParts<S> for RunIdentifier {
    type Rejection = Problem;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Path::<String>::from_request_parts(parts, state)
            .await
            .map(|Path(identifier)| RunIdentifier(identifier))
            .map_err(|_| {
                Problem::new(
                    ProblemType::RunNotFound,
                    "the identifier of the run is not valid UTF-8 text",
                )
            })
    }
}
