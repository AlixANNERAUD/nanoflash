//! The JSON Schema of the lines of a stream, for the tests.
//!
//! The tests read the file `schemas/stream-records.schema.json` of the crate. The schema is
//! written by hand: the tests check it against the records that the real `nanoflash` command and
//! the server write.

use jsonschema::{Draft, Validator};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The schemas whose objects have members that the schema does not name: each kind of error and
/// of warning has its own members.
const OPEN_SCHEMAS: [&str; 2] = ["ErrorObject", "Warning"];

/// The file of the schema.
pub fn schema_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("schemas/stream-records.schema.json")
}

/// The schema document.
pub fn document() -> Value {
    serde_json::from_str(&std::fs::read_to_string(schema_path()).unwrap()).unwrap()
}

/// Make the schema strict. The file is a contract for a tolerant reader: it accepts members that
/// it does not name, and values that an enumeration does not list. The tests must see such a
/// member or value as drift, so they change two things:
///
/// - `additionalProperties: false` goes into every object schema that names its members and says
///   nothing about the others, except in [`OPEN_SCHEMAS`];
/// - an enumeration that the file opens with `anyOf` (the list of the known values, then any
///   string) becomes the list.
fn close(value: &mut Value, members: bool) {
    match value {
        Value::Object(map) => {
            if members
                && map.get("properties").is_some_and(Value::is_object)
                && !map.contains_key("additionalProperties")
            {
                map.insert("additionalProperties".into(), Value::Bool(false));
            }
            let open_enumeration =
                map.get("anyOf")
                    .and_then(Value::as_array)
                    .and_then(|branches| match branches.as_slice() {
                        [known, plain]
                            if known.get("enum").is_some() && plain.get("enum").is_none() =>
                        {
                            Some(known.clone())
                        }
                        _ => None,
                    });
            if let Some(Value::Object(known)) = open_enumeration {
                map.remove("anyOf");
                map.extend(known);
            }
            for member in map.values_mut() {
                close(member, members);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| close(item, members)),
        _ => {}
    }
}

/// The definitions of the schema document, closed as [`close`] tells.
pub struct Schemas {
    definitions: Value,
}

impl Schemas {
    /// The definitions as the tests read them: strict.
    pub fn load() -> Schemas {
        let mut definitions = document()["$defs"].clone();
        for (name, schema) in definitions.as_object_mut().unwrap().iter_mut() {
            close(schema, !OPEN_SCHEMAS.contains(&name.as_str()));
        }
        Schemas { definitions }
    }

    /// The definitions as the file has them, as a tolerant reader reads them.
    pub fn tolerant() -> Schemas {
        Schemas {
            definitions: document()["$defs"].clone(),
        }
    }

    /// A validator for the definition `name`.
    pub fn named(&self, name: &str) -> Validator {
        let root = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "$defs": self.definitions,
            "$ref": format!("#/$defs/{name}"),
        });
        jsonschema::options()
            .with_draft(Draft::Draft202012)
            .should_validate_formats(true)
            .build(&root)
            .unwrap_or_else(|error| panic!("the schema is not valid: {error}"))
    }
}

/// The messages of the errors of `instance` against `validator`.
pub fn check(validator: &Validator, instance: &Value) -> Result<(), String> {
    let errors: Vec<String> = validator
        .iter_errors(instance)
        .map(|error| format!("{error} (at {})", error.instance_path()))
        .collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// The names of the record schemas that `StreamLine` allows.
pub fn record_names() -> BTreeSet<String> {
    document()["$defs"]["StreamLine"]["oneOf"]
        .as_array()
        .unwrap()
        .iter()
        .map(|member| {
            member["$ref"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// The checker of the lines of streams, and the record schemas that it has seen.
pub struct Lines {
    line: Validator,
    records: Vec<(String, Validator)>,
    pub seen: BTreeSet<String>,
    /// The members that the checked lines have, as `Record.member`.
    members: BTreeSet<String>,
}

impl Lines {
    pub fn new() -> Lines {
        let schemas = Schemas::load();
        let records = record_names()
            .into_iter()
            .map(|name| {
                let validator = schemas.named(&name);
                (name, validator)
            })
            .collect();
        Lines {
            line: schemas.named("StreamLine"),
            records,
            seen: BTreeSet::new(),
            members: BTreeSet::new(),
        }
    }

    /// Check one line of a stream against `StreamLine`, and against each record schema: exactly
    /// one record schema must accept it. Return its name.
    pub fn check(&mut self, line: &Value) -> Result<String, String> {
        check(&self.line, line).map_err(|message| format!("{line}: {message}"))?;
        let accepting: Vec<&str> = self
            .records
            .iter()
            .filter(|(_, validator)| validator.is_valid(line))
            .map(|(name, _)| name.as_str())
            .collect();
        match accepting.as_slice() {
            [name] => {
                let name = name.to_string();
                self.seen.insert(name.clone());
                for member in line
                    .as_object()
                    .into_iter()
                    .flat_map(|object| object.keys())
                {
                    self.members.insert(format!("{name}.{member}"));
                }
                Ok(name)
            }
            other => Err(format!("{line}: the record schemas {other:?} accept it")),
        }
    }

    /// The names of the record schemas that no checked line matched.
    pub fn missing(&self) -> BTreeSet<String> {
        record_names().difference(&self.seen).cloned().collect()
    }

    /// The members that a record schema names and that no checked line has, as
    /// `Record.member`.
    pub fn missing_members(&self) -> BTreeSet<String> {
        let document = document();
        let mut named = BTreeSet::new();
        for name in record_names() {
            for member in document["$defs"][&name]["properties"]
                .as_object()
                .unwrap()
                .keys()
            {
                named.insert(format!("{name}.{member}"));
            }
        }
        named.difference(&self.members).cloned().collect()
    }
}

/// Check every record of the server in `records` against `StreamLine`: each value that has a
/// `record` member. The other values are the output of the fake command, which writes what the
/// test needs. The helpers of the tests call this function for every run, so that the records
/// that the server writes are always checked, such as the exit codes 137 and 255 and
/// `timed-out-by-server`.
pub fn check_server_records(records: &[Value]) {
    static LINE: std::sync::OnceLock<Validator> = std::sync::OnceLock::new();
    let validator = LINE.get_or_init(|| Schemas::load().named("StreamLine"));
    for record in records
        .iter()
        .filter(|record| record.get("record").is_some())
    {
        check(validator, record).unwrap_or_else(|message| panic!("{record}: {message}"));
    }
}
