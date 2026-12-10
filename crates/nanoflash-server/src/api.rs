//! The HTTP interface: the health of the server, the targets, and the runs with their output.
//!
//! The server speaks HTTP/1.1 without TLS: a reverse proxy in front of it does TLS. Every
//! address except `/health`, `/openapi.json` and the old interface needs
//! `Authorization: Bearer <token>`.
//!
//! The routes are registered with their descriptions: [`openapi_router`] is the one list of
//! routes, and [`document`] is the OpenAPI document that it makes.

pub mod caller;
pub mod extract;
pub mod runs;
pub mod targets;
pub mod upload;

use crate::problem::{Problem, ProblemType};
use crate::state::State;
use axum::Router;
use axum::extract::{DefaultBodyLimit, State as Extracted};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use std::sync::Arc;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

/// The record schemas of the stream of a run: the `$defs` of this file go into the document.
const RECORD_SCHEMAS: &str = include_str!("../schemas/stream-records.schema.json");

/// The routes of the server, each with its description.
pub fn openapi_router() -> OpenApiRouter<Arc<State>> {
    // The upload checks its own limit, as it streams the image to a file.
    let (schemas, paths, route) = routes!(targets::create);
    let create = (schemas, paths, route.layer(DefaultBodyLimit::disable()));
    // The interface of the first versions: it reads the body and answers 410.
    let (schemas, paths, route) = routes!(targets::gone);
    let gone = (schemas, paths, route.layer(DefaultBodyLimit::disable()));
    OpenApiRouter::new()
        .routes(routes!(health))
        .routes(routes!(openapi_document))
        .routes(routes!(targets::list))
        .routes(create)
        .routes(routes!(runs::list))
        .routes(routes!(runs::get))
        .routes(routes!(runs::output))
        .routes(routes!(runs::cancel))
        .routes(routes!(runs::input))
        .routes(gone)
}

/// The router of the server, with its state.
pub fn router(state: Arc<State>) -> Router {
    let (router, _) = openapi_router().split_for_parts();
    router
        .fallback(not_found)
        // After every route: it sets the fallback of the methods that a route does not take.
        .method_not_allowed_fallback(method_not_allowed)
        .with_state(state)
}

/// The OpenAPI document of the interface: version 3.1, made from the routes, then completed.
///
/// utoipa cannot write what this document needs next, so the completion is a merge of JSON
/// values:
///
/// - `info`, the security scheme `bearer` and the default security requirement;
/// - the old interface is `deprecated`;
/// - the bodies of bytes are strings with the media type `application/octet-stream`;
/// - the public operations (`/health`, `/openapi.json` and the old interface) take no token;
/// - the record schemas of the stream, written by hand in JSON Schema, go into
///   `components/schemas` with their references rewritten;
/// - the response of the output is a stream of lines, so its media type names the schema of a
///   line with `x-oai-itemSchema` (the extension of the OpenAPI Initiative that brings the
///   `itemSchema` of OpenAPI 3.2 to 3.1).
///
/// A record schema with the name of a generated schema is an error: one would hide the other.
pub fn document() -> Result<Value, String> {
    let (_, openapi) = openapi_router().split_for_parts();
    let mut document = serde_json::to_value(&openapi)
        .map_err(|error| format!("cannot write the OpenAPI document: {error}"))?;
    let root = document
        .as_object_mut()
        .ok_or("the OpenAPI document is not an object")?;

    root.insert(
        "info".into(),
        json!({
            "title": "nanoflash-server",
            "version": env!("CARGO_PKG_VERSION"),
            "description": "The hardware test server of nanoflash: it takes a firmware image, runs it on a board with `nanoflash run`, and streams the output and the result.",
            "license": {"name": "MIT OR Apache-2.0", "identifier": "MIT OR Apache-2.0"},
        }),
    );
    root.insert("security".into(), json!([{"bearer": []}]));
    let paths = member(root, "paths")?;
    for (path, method) in [
        ("/health", "get"),
        ("/openapi.json", "get"),
        ("/targets/{name}/run", "post"),
    ] {
        operation(paths, path, method)?.insert("security".into(), json!([]));
    }
    // utoipa writes the bytes of a body as an array of integers. A body of bytes is a string
    // with the media type of the bytes.
    for item in paths.values_mut().filter_map(Value::as_object_mut) {
        for operation in item.values_mut().filter_map(Value::as_object_mut) {
            if let Some(content) = operation
                .get_mut("requestBody")
                .and_then(|body| body.get_mut("content"))
                .and_then(|content| content.get_mut("application/octet-stream"))
                .and_then(Value::as_object_mut)
            {
                content.insert(
                    "schema".into(),
                    json!({"type": "string", "contentMediaType": "application/octet-stream"}),
                );
            }
        }
    }
    // utoipa has no attribute for a deprecated operation that is not a deprecated function.
    operation(paths, "/targets/{name}/run", "post")?.insert("deprecated".into(), json!(true));
    operation(paths, "/runs/{identifier}/output", "get")?
        .get_mut("responses")
        .and_then(|responses| responses.get_mut("200"))
        .and_then(Value::as_object_mut)
        .ok_or("the output has no response 200")?
        .insert(
            "content".into(),
            json!({
                "application/x-ndjson": {
                    "x-oai-itemSchema": {"$ref": "#/components/schemas/StreamLine"},
                },
            }),
        );

    let components = member(root, "components")?;
    member(components, "securitySchemes")?.insert(
        "bearer".into(),
        json!({
            "type": "http",
            "scheme": "bearer",
            "description": "The token of a client of the configuration of the server.",
        }),
    );

    let records: Value = serde_json::from_str(RECORD_SCHEMAS)
        .map_err(|error| format!("the record schemas are not JSON: {error}"))?;
    let definitions = records
        .get("$defs")
        .and_then(Value::as_object)
        .ok_or("the record schemas have no $defs")?;
    let schemas = member(components, "schemas")?;
    for (name, schema) in definitions {
        let mut schema = schema.clone();
        rewrite_references(&mut schema);
        if schemas.insert(name.clone(), schema).is_some() {
            return Err(format!(
                "the schema {name} of the stream exists in the generated document too"
            ));
        }
    }
    Ok(document)
}

/// The object `name` of `parent`. It is created when `parent` has no such member.
fn member<'a>(
    parent: &'a mut Map<String, Value>,
    name: &str,
) -> Result<&'a mut Map<String, Value>, String> {
    parent
        .entry(name)
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| format!("the member {name} of the OpenAPI document is not an object"))
}

/// The operation `method` of `path`.
fn operation<'a>(
    paths: &'a mut Map<String, Value>,
    path: &str,
    method: &str,
) -> Result<&'a mut Map<String, Value>, String> {
    paths
        .get_mut(path)
        .and_then(|item| item.get_mut(method))
        .and_then(Value::as_object_mut)
        .ok_or_else(|| format!("the OpenAPI document has no operation {method} {path}"))
}

/// Point the references of `#/$defs/` to `#/components/schemas/`.
fn rewrite_references(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, member) in map.iter_mut() {
                match member {
                    Value::String(reference) if key == "$ref" => {
                        if let Some(name) = reference.strip_prefix("#/$defs/") {
                            *reference = format!("#/components/schemas/{name}");
                        }
                    }
                    other => rewrite_references(other),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(rewrite_references),
        _ => {}
    }
}

#[utoipa::path(
    get,
    path = "/health",
    operation_id = "health",
    summary = "Tell that the server runs",
    description = "The answer needs no token. Use it for a check of a proxy or of a supervisor.",
    responses(
        (status = 200, description = "The server runs. The body is `ok`.", body = String, content_type = "text/plain"),
    ),
)]
async fn health() -> Response {
    let mut response = (StatusCode::OK, "ok").into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    response
}

#[utoipa::path(
    get,
    path = "/openapi.json",
    operation_id = "getOpenApiDocument",
    summary = "Read the OpenAPI document of the interface",
    description = "The answer needs no token. The server makes the document once, when it starts.",
    responses(
        (status = 200, description = "The OpenAPI document, version 3.1.", body = Object, content_type = "application/json"),
    ),
)]
async fn openapi_document(Extracted(state): Extracted<Arc<State>>) -> Response {
    let mut response = Response::new(axum::body::Body::from(state.document.clone()));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    response
}

async fn not_found() -> Problem {
    Problem::new(ProblemType::NotFound, "no such address")
}

async fn method_not_allowed() -> Problem {
    Problem::new(ProblemType::MethodNotAllowed, "method not allowed")
}
