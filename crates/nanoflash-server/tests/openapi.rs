//! The OpenAPI document: the file of the crate, the document that the server serves and the
//! command that prints it are one text, the document is valid OpenAPI 3.1, and the answers of the
//! server match the schemas of the document.
//!
//! `tests/data/openapi-3.1-schema.json` is the JSON Schema of OpenAPI 3.1 documents, version
//! 2022-10-07. Source: https://spec.openapis.org/oas/3.1/schema/2022-10-07. Author: the OpenAPI
//! Initiative. Licence: Apache-2.0.
//!
//! To write the file again after a change of the interface, run
//! `cargo run -p nanoflash-server -- openapi > crates/nanoflash-server/openapi.json`.

#![cfg(unix)]

mod common;

use common::*;
use hyper::StatusCode;
use jsonschema::{Draft, Validator};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

const REGENERATE: &str =
    "run: cargo run -p nanoflash-server -- openapi > crates/nanoflash-server/openapi.json";

fn file_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("openapi.json")
}

fn file() -> String {
    std::fs::read_to_string(file_path()).unwrap()
}

fn document() -> Value {
    serde_json::from_str(&file()).unwrap()
}

/// The pairs (method, path) of the operations of `document`.
fn operations(document: &Value) -> BTreeSet<(String, String)> {
    const METHODS: [&str; 8] = [
        "get", "put", "post", "delete", "options", "head", "patch", "trace",
    ];
    let mut found = BTreeSet::new();
    for (path, item) in document["paths"].as_object().unwrap() {
        for method in item.as_object().unwrap().keys() {
            if METHODS.contains(&method.as_str()) {
                found.insert((method.to_ascii_uppercase(), path.clone()));
            }
        }
    }
    found
}

/// A validator for the schema `name` of the components of `document`.
fn schema(document: &Value, name: &str) -> Validator {
    let root = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "components": document["components"],
        "$ref": format!("#/components/schemas/{name}"),
    });
    jsonschema::options()
        .with_draft(Draft::Draft202012)
        .should_validate_formats(true)
        .build(&root)
        .unwrap_or_else(|error| panic!("the schema {name} is not valid: {error}"))
}

fn accepts(validator: &Validator, instance: &Value, what: &str) {
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect();
    // The document is long: show the start of the instance only.
    let shown: String = instance.to_string().chars().take(300).collect();
    assert!(errors.is_empty(), "{what}: {shown}: {}", errors.join("; "));
}

#[tokio::test]
async fn the_served_document_equals_the_file() {
    let server = Server::start(&[]);
    // No token: the document is public.
    let (status, headers, body) = server.call("GET", "/openapi.json", None, "").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(headers["content-type"], "application/json");
    let served: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(served, document(), "the file is out of date; {REGENERATE}");
}

#[test]
fn the_command_prints_the_file() {
    let output = Command::new(binary()).arg("openapi").output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        file(),
        "the file is out of date; {REGENERATE}"
    );
}

#[test]
fn the_document_is_valid_openapi_3_1() {
    let document = document();
    assert_eq!(document["openapi"], "3.1.0");
    assert_eq!(document["info"]["title"], "nanoflash-server");
    assert_eq!(document["info"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(document["info"]["license"]["name"], "MIT OR Apache-2.0");
    assert_eq!(
        document["components"]["securitySchemes"]["bearer"],
        json!({
            "type": "http",
            "scheme": "bearer",
            "description": "The token of a client of the configuration of the server.",
        })
    );
    assert_eq!(document["security"], json!([{"bearer": []}]));

    let meta: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/openapi-3.1-schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let validator = jsonschema::options()
        .with_draft(Draft::Draft202012)
        .build(&meta)
        .unwrap();
    accepts(&validator, &document, "the document");

    // The meta-schema does not follow the references: every reference of the document must name a
    // schema of its components.
    let mut references = BTreeSet::new();
    collect_references(&document, &mut references);
    let schemas = document["components"]["schemas"].as_object().unwrap();
    for reference in references {
        let name = reference
            .strip_prefix("#/components/schemas/")
            .unwrap_or_else(|| panic!("the reference {reference} is not in the components"));
        assert!(schemas.contains_key(name), "no schema {name}");
    }
}

fn collect_references(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, member) in map {
                match member {
                    Value::String(reference) if key == "$ref" => {
                        found.insert(reference.clone());
                    }
                    other => collect_references(other, found),
                }
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|item| collect_references(item, found)),
        _ => {}
    }
}

#[test]
fn the_operations_are_the_interface() {
    let expected: BTreeSet<(String, String)> = [
        ("GET", "/health"),
        ("GET", "/openapi.json"),
        ("GET", "/targets"),
        ("POST", "/targets/{name}/runs"),
        ("GET", "/runs"),
        ("GET", "/runs/{identifier}"),
        ("GET", "/runs/{identifier}/output"),
        ("POST", "/runs/{identifier}/input"),
        ("POST", "/runs/{identifier}/cancel"),
        ("POST", "/targets/{name}/run"),
    ]
    .iter()
    .map(|(method, path)| (method.to_string(), path.to_string()))
    .collect();
    let document = document();
    assert_eq!(operations(&document), expected);

    // The old interface is deprecated and answers 410. The public operations take no token.
    let paths = &document["paths"];
    assert_eq!(paths["/targets/{name}/run"]["post"]["deprecated"], true);
    assert!(paths["/targets/{name}/run"]["post"]["responses"]["410"].is_object());
    for (path, method) in [
        ("/health", "get"),
        ("/openapi.json", "get"),
        ("/targets/{name}/run", "post"),
    ] {
        assert_eq!(
            paths[path][method]["security"],
            json!([]),
            "{method} {path}"
        );
    }
    // Every operation has an identifier of its own.
    let identifiers: BTreeSet<&str> = paths
        .as_object()
        .unwrap()
        .values()
        .flat_map(|item| item.as_object().unwrap().values())
        .filter_map(|operation| operation["operationId"].as_str())
        .collect();
    assert_eq!(identifiers.len(), expected.len(), "{identifiers:?}");
}

#[tokio::test]
async fn every_documented_operation_is_routed() {
    let server = Server::start(&[]);
    for (method, path) in operations(&document()) {
        let concrete = path
            .replace("{name}", "board-1")
            .replace("{identifier}", "00000000-0000-7000-8000-000000000000");
        let (status, headers, body) = server.call(&method, &concrete, Some(TOKEN), "").await;
        // A route that does not exist answers `not-found`, and a method that the route does not
        // take answers `method-not-allowed`: the document must not name either.
        if headers
            .get("content-type")
            .is_some_and(|value| value == "application/problem+json")
        {
            let value: Value = serde_json::from_str(&body).unwrap();
            let kind = value["type"].as_str().unwrap();
            assert!(
                !kind.ends_with("#not-found") && !kind.ends_with("#method-not-allowed"),
                "{method} {path}: {status} {body}"
            );
        }
    }
}

#[test]
fn the_output_names_its_record_schema() {
    let document = document();
    let media = &document["paths"]["/runs/{identifier}/output"]["get"]["responses"]["200"]["content"]
        ["application/x-ndjson"];
    assert_eq!(
        media["x-oai-itemSchema"],
        json!({"$ref": "#/components/schemas/StreamLine"})
    );
    assert!(document["components"]["schemas"]["StreamLine"].is_object());
    assert!(
        !file().contains("#/$defs/"),
        "a reference points to $defs, which the document does not have"
    );
}

#[tokio::test]
async fn answers_match_their_schemas() {
    let document = document();
    let server = Server::start(&[]);

    // A created run: queued or running, and then finished.
    let script = "echo '{\"timestamp\":\"2026-12-09T10:00:00.000Z\",\"line\":\"hello\"}'\n";
    let (status, _, created) = server.create("board-1", "?until=hello", script).await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let run_schema = schema(&document, "RunView");
    accepts(&run_schema, &created, "the created run");
    let identifier = created["identifier"].as_str().unwrap();

    let (followed, records) = server.output(identifier, "?follow=true").await;
    assert_eq!(followed, StatusCode::OK);
    let finished = server.wait_finished(identifier).await;
    accepts(&run_schema, &finished, "the finished run");
    assert_eq!(finished["exit-code"], 0);
    assert_eq!(finished["stopped-by"], Value::Null);

    // A run that the server stopped: `stopped-by` and `exit-code` have their other forms.
    let (_, _, held) = server.create("board-1", "", "sleep 30\n").await;
    let held = held["identifier"].as_str().unwrap();
    let (status, _, cancelled) = server
        .call("POST", &format!("/runs/{held}/cancel"), Some(TOKEN), "")
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{cancelled}");
    accepts(
        &run_schema,
        &serde_json::from_str(&cancelled).unwrap(),
        "the cancelled run",
    );
    let stopped = server.wait_finished(held).await;
    accepts(&run_schema, &stopped, "the stopped run");
    assert_eq!(stopped["stopped-by"], "cancel");

    // The list and the targets.
    let (status, _, body) = server.call("GET", "/runs", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    let list: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 2, "{body}");
    for run in list.as_array().unwrap() {
        accepts(&run_schema, run, "a run of the list");
    }
    let (status, _, body) = server.call("GET", "/targets", Some(TOKEN), "").await;
    assert_eq!(status, StatusCode::OK);
    let targets: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(targets.as_array().unwrap().len(), 2, "{body}");
    let target_schema = schema(&document, "TargetStatus");
    for target in targets.as_array().unwrap() {
        accepts(&target_schema, target, "a target");
    }

    // Problems without the member `written`. Only `input-full` has it, and its own test checks it.
    let problem_schema = schema(&document, "ProblemDetail");
    let (status, headers, body) = server.call("GET", "/runs/not-a-run", Some(TOKEN), "").await;
    let detail = problem(status, &headers, &body, "run-not-found");
    accepts(&problem_schema, &detail, "the problem run-not-found");
    let (status, headers, body) = server.call("GET", "/runs", None, "").await;
    let detail = problem(status, &headers, &body, "unauthorized");
    accepts(&problem_schema, &detail, "the problem unauthorized");

    // The records of the run are lines of the stream.
    let line_schema = schema(&document, "StreamLine");
    let records = output(&records);
    assert_eq!(records.len(), 2, "{records:?}");
    for record in &records {
        accepts(&line_schema, record, "a record");
    }
}

/// The problem `input-full` is the only one with the member `written`. A real body of it, from a
/// command that does not read its standard input, matches the schema `ProblemDetail`.
#[tokio::test]
async fn the_input_full_problem_matches_the_schema() {
    let server = Server::start(&[("client-timeout", "\"1s\"")]);
    let (status, _, run) = server.create("board-1", "", "sleep 10\n".to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{run}");
    let identifier = run["identifier"].as_str().unwrap();
    wait_running(&server, identifier).await;

    let (headers, body, _) = fill_pipe(&server, identifier).await;
    let detail = problem(
        StatusCode::SERVICE_UNAVAILABLE,
        &headers,
        &body,
        "input-full",
    );
    let written = detail["written"].as_u64();
    assert!(
        written.is_some_and(|written| written <= 65536),
        "the member written is missing or too long: {detail}"
    );
    let document = document();
    accepts(
        &schema(&document, "ProblemDetail"),
        &detail,
        "the problem input-full",
    );

    // The schema does not accept `written` of another type: the check is not vacuous.
    let mut wrong = detail.clone();
    wrong["written"] = json!("many");
    assert!(
        !schema(&document, "ProblemDetail").is_valid(&wrong),
        "a text for written passed the schema"
    );

    let (status, _, body) = server
        .call(
            "POST",
            &format!("/runs/{identifier}/cancel"),
            Some(TOKEN),
            "",
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    server.wait_finished(identifier).await;
}
