//! The JSON Schema of the lines of a stream (`schemas/stream-records.schema.json`).
//!
//! The records of the real `nanoflash` command and of the server are checked against the schema
//! in `tests/nanoflash.rs`. These tests check the schema itself.

#![cfg(unix)]

mod common;

use common::schema::{self, Lines, Schemas};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The file is a valid schema of the draft 2020-12, and every reference in it has a target.
#[test]
fn the_schema_is_valid() {
    let document = schema::document();
    assert_eq!(
        document["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    jsonschema::meta::validate(&document).unwrap_or_else(|error| panic!("{error}"));
    let text = serde_json::to_string(&document).unwrap();
    for reference in text.split("\"$ref\":\"").skip(1) {
        let reference = reference.split('"').next().unwrap();
        let pointer = reference.strip_prefix('#').unwrap();
        assert!(
            document.pointer(pointer).is_some(),
            "the reference {reference} has no target"
        );
    }
}

/// `StreamLine` allows exactly the definitions that end with `Record`, and the other
/// definitions are used by a record.
#[test]
fn the_line_allows_every_record() {
    let document = schema::document();
    let definitions = document["$defs"].as_object().unwrap();
    let records: BTreeSet<String> = definitions
        .keys()
        .filter(|name| name.ends_with("Record"))
        .cloned()
        .collect();
    assert_eq!(schema::record_names(), records);
    let text = serde_json::to_string(&document).unwrap();
    for name in definitions.keys().filter(|name| *name != "StreamLine") {
        let reference = format!("\"#/$defs/{name}\"");
        assert!(
            records.contains(name) || text.contains(&reference),
            "nothing uses {name}"
        );
    }
}

/// The schemas of the records are closed: a record that the schema does not describe is refused,
/// and exactly one schema accepts each record.
#[test]
fn records_are_told_apart() {
    let mut lines = Lines::new();
    let time = "2026-12-09T10:00:00.000Z";
    let accepted = [
        (json!({"timestamp": time, "line": "hello"}), "LineRecord"),
        (
            json!({"timestamp": time, "line": "hel", "complete": false}),
            "LineRecord",
        ),
        (
            json!({"timestamp": time, "event": "result", "result": null}),
            "ResultRecord",
        ),
        (
            json!({"timestamp": time, "event": "result", "result": "passed", "matched": "ok", "line": "all ok"}),
            "ResultRecord",
        ),
        (
            json!({"timestamp": time, "event": "disconnected"}),
            "DisconnectedRecord",
        ),
        (
            json!({"record": "server-log", "text": "warning"}),
            "ServerLogRecord",
        ),
        (
            json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false}),
            "ServerResultRecord",
        ),
    ];
    for (record, name) in accepted {
        assert_eq!(lines.check(&record).unwrap(), name, "{record}");
    }
    let refused: [Value; 9] = [
        json!({"timestamp": time}),
        json!({"line": "no time"}),
        json!({"timestamp": time, "line": "x", "complete": true}),
        json!({"timestamp": time, "line": "x", "extra": 1}),
        json!({"timestamp": time, "event": "unknown"}),
        json!({"timestamp": time, "event": "result", "result": "lost"}),
        json!({"record": "server-result", "exit-code": 256, "timed-out-by-server": false}),
        json!({"record": "server-result"}),
        json!({"record": "unknown"}),
    ];
    for record in refused {
        assert!(lines.check(&record).is_err(), "{record}");
    }
}

/// The members of a report that the schema does not name fail the tests, although the file
/// leaves them allowed for a client.
#[test]
fn nested_objects_are_closed_in_the_tests_only() {
    let document = schema::document();
    assert!(document["$defs"]["FlashReport"]["additionalProperties"].is_null());
    let strict = Schemas::load().named("FlashReport");
    let report = json!({
        "board": "b", "chip": {"protocol": "samba", "chip": "c", "flash_size": null,
            "secure_download_mode": false, "usb": null, "writable_from": null,
            "writable_to": null, "erases_to_end": false},
        "images": [], "verified": true, "warnings": []
    });
    schema::check(&strict, &report).unwrap();
    let mut extra = report.clone();
    extra["new"] = json!(1);
    assert!(schema::check(&strict, &extra).is_err());
}
