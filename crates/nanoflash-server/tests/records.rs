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
            json!({"timestamp": time, "event": "sent", "step": 1, "bytes": 5}),
            "SentRecord",
        ),
        (
            json!({"timestamp": time, "event": "result", "result": "timed-out", "step": 2, "steps": 3, "line_number": 7, "action": "expect \"login: \"", "pattern": "login: ", "limit_ms": 5000, "cause": "step-limit", "received": "boot\r\n"}),
            "ResultRecord",
        ),
        (
            json!({"record": "server-log", "text": "warning"}),
            "ServerLogRecord",
        ),
        (
            json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false, "stopped-by": null}),
            "ServerResultRecord",
        ),
        (
            json!({"record": "server-result", "exit-code": null, "timed-out-by-server": false, "stopped-by": "queue-wait"}),
            "ServerResultRecord",
        ),
    ];
    for (record, name) in accepted {
        assert_eq!(lines.check(&record).unwrap(), name, "{record}");
    }
    let refused: [Value; 11] = [
        json!({"timestamp": time}),
        json!({"line": "no time"}),
        json!({"timestamp": time, "line": "x", "complete": true}),
        json!({"timestamp": time, "line": "x", "extra": 1}),
        json!({"timestamp": time, "event": "unknown"}),
        json!({"timestamp": time, "event": "result", "result": "lost"}),
        json!({"record": "server-result", "exit-code": 256, "timed-out-by-server": false, "stopped-by": null}),
        json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false, "stopped-by": 3}),
        json!({"record": "server-result", "exit-code": 0, "timed-out-by-server": false}),
        json!({"record": "server-result"}),
        json!({"record": "unknown"}),
    ];
    for record in refused {
        assert!(lines.check(&record).is_err(), "{record}");
    }
}

/// The file is a contract for a tolerant reader. A record with a member that the file does not
/// name, or with a value that an enumeration does not list, still matches exactly one record
/// schema. A record with a new `event` value matches none. The tests read the same objects
/// strictly: they see the member and the value as drift.
#[test]
fn the_file_is_tolerant_and_the_tests_are_strict() {
    let document = schema::document();
    for name in schema::record_names() {
        assert!(
            document["$defs"][&name]["additionalProperties"].is_null(),
            "{name} refuses members that it does not name"
        );
    }
    let time = "2026-12-09T10:00:00.000Z";
    let tolerant = Schemas::tolerant();
    let strict = Schemas::load();
    let line = tolerant.named("StreamLine");
    let strict_line = strict.named("StreamLine");
    let report = json!({
        "board": "b", "chip": {"protocol": "samba", "chip": "c", "flash_size": null,
            "secure_download_mode": false, "usb": null, "writable_from": null,
            "writable_to": null, "erases_to_end": false},
        "images": [], "verified": true, "warnings": []
    });
    let mut new_protocol = report.clone();
    new_protocol["chip"]["protocol"] = json!("dfu");
    let mut new_member = report.clone();
    new_member["new"] = json!(1);
    for (record, tolerated) in [
        (json!({"timestamp": time, "line": "x", "new": 1}), true),
        (
            json!({"timestamp": time, "event": "flashed", "report": new_protocol}),
            true,
        ),
        (
            json!({"timestamp": time, "event": "flashed", "report": new_member}),
            true,
        ),
        (
            json!({"timestamp": time, "event": "error", "errors": [{"kind": "k", "class": "future", "message": "m"}]}),
            true,
        ),
        (
            json!({"timestamp": time, "event": "result", "result": "future"}),
            true,
        ),
        (json!({"timestamp": time, "event": "future"}), false),
        (json!({"record": "future"}), false),
    ] {
        assert_eq!(line.is_valid(&record), tolerated, "{record}");
        assert!(!strict_line.is_valid(&record), "{record}");
    }
    // A result record has a `line` member, as `LineRecord` has. The members `event` and `line`
    // keep the two apart, although both schemas accept members that they do not name.
    let line_and_event = json!({"timestamp": time, "line": "x", "matched": "x", "event": "result", "result": "passed"});
    assert_eq!(Lines::new().check(&line_and_event).unwrap(), "ResultRecord");
    let matches = |record: &Value, name: &str| tolerant.named(name).is_valid(record);
    assert!(matches(&line_and_event, "ResultRecord"));
    assert!(!matches(&line_and_event, "LineRecord"));
    assert!(line.is_valid(&line_and_event));
}
