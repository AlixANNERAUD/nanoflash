//! The WebAssembly module of the nanoflash web package for scripted serial sessions.
//!
//! The module exports [`SerialSession`], a session over a Web Serial port: send text, wait for a
//! regular expression with a time limit, and answer a prompt only when the device is quiet. It is
//! a module of its own: the regular expression engine would not fit in the size budget of the
//! other modules, and a page that needs no session does not load it.
//!
//! Values cross as plain JavaScript objects. A failure is thrown as the serde form of a
//! [`nanoflash_session::Error`] (kebab-case `kind`) with its `message` (the text to show) and its
//! `class` (`input` for a pattern that is not valid, else `device`). A malformed argument is
//! `{ kind: "invalid-argument", message, class: "input" }`.

#![forbid(unsafe_code)]

use core::time::Duration;
use js_sys::JSON;
use nanoflash_session::{Error, Match, Pattern, Session, SessionOptions};
use nanoflash_web_serial::{BrowserClock, WebSerialPort};
use serde::Deserialize;
use serde_json::{Map, Value};
use wasm_bindgen::prelude::*;

/// The longest time limit: 7 days, as the command line accepts.
const MAXIMUM_MILLISECONDS: f64 = 604_800_000.0;

/// A JSON value as a JavaScript value.
fn to_js(value: &Value) -> JsValue {
    // The text of a `Value` is always valid JSON.
    JSON::parse(&value.to_string()).unwrap_or(JsValue::NULL)
}

/// `fields` with the `message` (the text to show) and the `class` of an error, as a JavaScript
/// value.
fn thrown(mut fields: Map<String, Value>, message: String, class: &str) -> JsValue {
    fields.insert("message".into(), Value::String(message));
    fields.insert("class".into(), Value::String(class.into()));
    to_js(&Value::Object(fields))
}

/// An error that has a `kind` only.
fn with_kind(kind: &str, message: String) -> JsValue {
    let mut fields = Map::new();
    fields.insert("kind".into(), Value::String(kind.into()));
    thrown(fields, message, "input")
}

/// An error of a session as the JavaScript value thrown: its serde form, whose `kind` is
/// `pattern`, `timeout`, `disconnected`, `transport` or `clock-stopped`, with its `message` and
/// its `class`.
fn failure(error: &Error) -> JsValue {
    let class = if matches!(error, Error::Pattern { .. }) {
        "input"
    } else {
        "device"
    };
    let fields = match serde_json::to_value(error) {
        Ok(Value::Object(fields)) => fields,
        _ => Map::new(),
    };
    thrown(fields, error.to_string(), class)
}

/// A malformed argument.
fn invalid_argument(message: String) -> JsValue {
    with_kind("invalid-argument", message)
}

/// A time limit in milliseconds, as a duration. A value that is not a positive finite number of
/// at most 7 days is an invalid argument.
fn duration(milliseconds: f64, name: &str) -> Result<Duration, JsValue> {
    if milliseconds.is_finite() && milliseconds > 0.0 && milliseconds <= MAXIMUM_MILLISECONDS {
        Ok(Duration::from_secs_f64(milliseconds / 1000.0))
    } else {
        Err(invalid_argument(format!(
            "{name} must be a number of milliseconds from 1 to 604800000, found {milliseconds}"
        )))
    }
}

fn pattern(text: &str) -> Result<Pattern, JsValue> {
    Pattern::new(text).map_err(|error| failure(&error))
}

/// A match as `{ before, matched, groups }`: a group that did not take part is `null`.
fn matched(found: &Match) -> JsValue {
    let groups = found
        .groups
        .iter()
        .map(|group| group.clone().map_or(Value::Null, Value::String))
        .collect();
    let mut fields = Map::new();
    fields.insert("before".into(), Value::String(found.before.clone()));
    fields.insert("matched".into(), Value::String(found.matched.clone()));
    fields.insert("groups".into(), Value::Array(groups));
    to_js(&Value::Object(fields))
}

/// The error of a call on a session that is closed.
fn closed() -> JsValue {
    with_kind("session-closed", "the session is closed".into())
}

/// The options of `SerialSession.open`, as JSON.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct OpenOptions {
    baud_rate: u32,
    buffer_limit: Option<usize>,
}

impl Default for OpenOptions {
    fn default() -> Self {
        OpenOptions {
            baud_rate: 115_200,
            buffer_limit: None,
        }
    }
}

/// A scripted session over a Web Serial port. The page calls one method at a time: the
/// TypeScript wrapper of the package queues the calls.
#[wasm_bindgen]
pub struct SerialSession {
    inner: Option<Session<WebSerialPort, BrowserClock>>,
}

#[wasm_bindgen]
impl SerialSession {
    /// Opens `port`, the `SerialPort` given by the page, with `options`
    /// (`{"baud_rate": 115200, "buffer_limit": null}`).
    pub async fn open(port: JsValue, options: String) -> Result<SerialSession, JsValue> {
        let options: OpenOptions = serde_json::from_str(&options).map_err(|error| {
            invalid_argument(format!("the options of openSession are invalid: {error}"))
        })?;
        let opened = WebSerialPort::open(port, options.baud_rate)
            .await
            .map_err(|error| {
                failure(&Error::Transport {
                    message: error.to_string(),
                })
            })?;
        let mut session_options = SessionOptions::default();
        if let Some(limit) = options.buffer_limit {
            session_options = session_options.with_buffer_limit(limit);
        }
        Ok(SerialSession {
            inner: Some(Session::with_options(
                opened,
                BrowserClock,
                &session_options,
            )),
        })
    }

    /// Sends `text`, encoded as UTF-8.
    pub async fn send(&mut self, text: String) -> Result<(), JsValue> {
        let session = self.inner.as_mut().ok_or_else(closed)?;
        session.send(&text).await.map_err(|error| failure(&error))
    }

    /// Sends `bytes` unchanged.
    #[wasm_bindgen(js_name = sendBytes)]
    pub async fn send_bytes(&mut self, bytes: Vec<u8>) -> Result<(), JsValue> {
        let session = self.inner.as_mut().ok_or_else(closed)?;
        session
            .send_bytes(&bytes)
            .await
            .map_err(|error| failure(&error))
    }

    /// Waits until the regular expression `pattern` matches the text that the device sent since
    /// the last match, for at most `timeout_ms`. Returns `{ before, matched, groups }`.
    pub async fn expect(&mut self, pattern: String, timeout_ms: f64) -> Result<JsValue, JsValue> {
        let timeout = duration(timeout_ms, "the time limit")?;
        let pattern = self::pattern(&pattern)?;
        let session = self.inner.as_mut().ok_or_else(closed)?;
        session
            .expect(&pattern, timeout)
            .await
            .map(|found| matched(&found))
            .map_err(|error| failure(&error))
    }

    /// Waits until the device sent no byte for `quiet_ms`, then sends `answer` if the last match
    /// of `prompt` ends the text that the device sent (white space can follow it). It waits again
    /// when the prompt is stale, and gives up after `timeout_ms`. Returns the match of the prompt.
    #[wasm_bindgen(js_name = answerWhenQuiet)]
    pub async fn answer_when_quiet(
        &mut self,
        prompt: String,
        answer: String,
        quiet_ms: f64,
        timeout_ms: f64,
    ) -> Result<JsValue, JsValue> {
        let quiet = duration(quiet_ms, "the quiet time")?;
        let timeout = duration(timeout_ms, "the time limit")?;
        let prompt = self::pattern(&prompt)?;
        let session = self.inner.as_mut().ok_or_else(closed)?;
        session
            .answer_when_quiet(&prompt, &answer, quiet, timeout)
            .await
            .map(|found| matched(&found))
            .map_err(|error| failure(&error))
    }

    /// Closes the port. A closed session refuses every call.
    pub async fn close(&mut self) {
        if let Some(session) = self.inner.take() {
            let _ = session.into_port().close().await;
        }
    }
}
