//! The text format of a USB session: control transfers, bulk transfers, interface selections,
//! resets.
//!
//! A line starts with `>` (the host calls the device), `<` (the answer of the device), `!` (a
//! directive) or `#` (a comment). The first line that is not a comment is `! identity`.
//!
//! ```text
//! ! identity 0483:df11 377A35643238
//! > in standard device 06 0200 0000 len 255
//! < 09 02 36 00
//! > select 0 0
//! > out class interface 01 0000 0000 21 00 00 00 08
//! > in class interface 03 0000 0000 len 6
//! < 00 64 00 00 04 00
//! ! sleep 100
//! > out class interface 01 0002 0000 ..2048
//! ! stall
//! > reset
//! ! reopen 0483:df11 377A35643238 class=fe/01
//! > bulk-out 03 0b d1 1f 43 ..28
//! > bulk-in 84 len 64
//! <
//! > clear-halt 84
//! ```
//!
//! After `> in` and `> bulk-in`, the next line is the outcome: `<` with the bytes of the answer
//! (none is a valid answer), `! stall`, `! timeout` or `! disconnect`. After `> out`,
//! `> bulk-out`, `> clear-halt`, `> select` and `> reset`, the same three directives make the
//! call fail. Without one, the call succeeds.
//!
//! A bulk line names the address of the endpoint in hexadecimal, with bit 7 set for an IN
//! endpoint. `> bulk-in` gives the length of the buffer, at most 65536. `> bulk-out` gives the
//! bytes as `> out` does: no bytes is a zero-length packet.
//!
//! `! reopen` ends with the interfaces of the device. Each one is a word `class=fe/01/02`: the
//! class, the subclass and the protocol, in hexadecimal. The subclass and the protocol are
//! optional (`class=fe/01`, `class=fe`), because a recording writes only the parts that the filter
//! has. A part that the word does not write counts as 0 in a replay. The words come after the
//! identity and the serial number. A provider that has an interface in its filter opens only a
//! device that has the interface.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use super::transcript::{
    HostToken, OpenFailure, Piece, TranscriptError, parse_byte, parse_hex_u16, parse_identity,
    pieces, tokens_from, write_identity,
};
use nanoflash_layout::transport::{
    ControlRequest, Duration, InterfaceFilter, MAXIMUM_BULK_LENGTH, Recipient, RequestKind,
    UsbIdentity,
};

/// One thing that happened on the device.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum UsbEvent {
    /// `control_in` with a buffer of `length` bytes.
    In {
        /// The setup stage.
        request: ControlRequest,
        /// The length of the buffer, which is the length of the request.
        length: usize,
    },
    /// `control_out` with these bytes.
    Out {
        /// The setup stage.
        request: ControlRequest,
        /// The bytes that the host sends.
        data: Vec<HostToken>,
    },
    /// The bytes that the device answers to the `In` or the `BulkIn` before it.
    Answer(Vec<u8>),
    /// `bulk_in` with a buffer of `length` bytes.
    BulkIn {
        /// The address of the endpoint.
        endpoint: u8,
        /// The length of the buffer.
        length: usize,
    },
    /// `bulk_out` with these bytes.
    BulkOut {
        /// The address of the endpoint.
        endpoint: u8,
        /// The bytes that the host sends.
        data: Vec<HostToken>,
    },
    /// `clear_halt`.
    ClearHalt {
        /// The address of the endpoint.
        endpoint: u8,
    },
    /// `select_interface`.
    Select {
        /// The interface number.
        interface: u8,
        /// The alternate setting.
        alternate: u8,
    },
    /// `reset`.
    Reset,
    /// `sleep`.
    Sleep(Duration),
    /// The call before it fails with a stall.
    Stall,
    /// The call before it fails with a timeout.
    Timeout,
    /// The call before it fails with `Disconnected`.
    Disconnect,
    /// `UsbProvider::open` succeeded with a device of this identity and these interfaces.
    Reopen {
        /// The vendor, the product and the serial number of the device.
        identity: UsbIdentity,
        /// The interfaces that the device has, with the parts that the transcript writes.
        interfaces: Vec<InterfaceFilter>,
    },
    /// The next `UsbProvider::open` fails like this.
    OpenFails(OpenFailure),
}

/// An event and the line it was read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbEntry {
    /// The 1-based line of the transcript.
    pub line: usize,
    /// What happened.
    pub event: UsbEvent,
}

/// A USB session: the identity of the first device and the events in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbTranscript {
    /// The identity of the first device.
    pub identity: UsbIdentity,
    /// The events, in order.
    pub events: Vec<UsbEntry>,
}

fn kind_from_name(name: &str) -> Result<RequestKind, String> {
    match name {
        "standard" => Ok(RequestKind::Standard),
        "class" => Ok(RequestKind::Class),
        "vendor" => Ok(RequestKind::Vendor),
        other => Err(format!(
            "`{other}` is not a request kind, use standard, class or vendor"
        )),
    }
}

fn recipient_from_name(name: &str) -> Result<Recipient, String> {
    match name {
        "device" => Ok(Recipient::Device),
        "interface" => Ok(Recipient::Interface),
        "endpoint" => Ok(Recipient::Endpoint),
        "other" => Ok(Recipient::Other),
        other => Err(format!(
            "`{other}` is not a recipient, use device, interface, endpoint or other"
        )),
    }
}

fn kind_name(kind: RequestKind) -> &'static str {
    match kind {
        RequestKind::Standard => "standard",
        RequestKind::Class => "class",
        RequestKind::Vendor => "vendor",
    }
}

fn recipient_name(recipient: Recipient) -> &'static str {
    match recipient {
        Recipient::Device => "device",
        Recipient::Interface => "interface",
        Recipient::Endpoint => "endpoint",
        Recipient::Other => "other",
    }
}

/// The next `count` pieces, which must be words.
fn take_words<'a>(
    pieces: &mut alloc::vec::IntoIter<Piece<'a>>,
    count: usize,
    what: &str,
) -> Result<Vec<&'a str>, String> {
    let mut words = Vec::new();
    for _ in 0..count {
        match pieces.next() {
            Some(Piece::Word(word)) => words.push(word),
            _ => return Err(format!("expected {what}")),
        }
    }
    Ok(words)
}

const SETUP: &str = "a kind, a recipient, a request, a value and an index";

fn parse_request(words: &[&str]) -> Result<ControlRequest, String> {
    let [kind, recipient, request, value, index] = words else {
        return Err(format!("expected {SETUP}"));
    };
    let number = |text: &str| {
        parse_hex_u16(text).ok_or_else(|| format!("`{text}` is not a 16-bit hexadecimal number"))
    };
    Ok(ControlRequest {
        kind: kind_from_name(kind)?,
        recipient: recipient_from_name(recipient)?,
        request: parse_byte(request)?,
        value: number(value)?,
        index: number(index)?,
    })
}

fn parse_decimal(text: &str, what: &str) -> Result<u8, String> {
    text.parse::<u8>()
        .map_err(|_| format!("`{text}` is not {what}, write a number from 0 to 255"))
}

fn parse_bulk_length(text: &str) -> Result<usize, String> {
    text.parse::<usize>()
        .ok()
        .filter(|length| *length <= MAXIMUM_BULK_LENGTH)
        .ok_or_else(|| format!("`{text}` is not a length from 0 to {MAXIMUM_BULK_LENGTH}"))
}

fn parse_host(text: &str) -> Result<UsbEvent, String> {
    let mut pieces = pieces(text)?.into_iter();
    let action = match pieces.next() {
        Some(Piece::Word(action)) => action,
        _ => {
            return Err(
                "a `>` line needs `in`, `out`, `bulk-in`, `bulk-out`, `clear-halt`, `select` or \
                 `reset`"
                    .to_string(),
            );
        }
    };
    let event = match action {
        "in" => {
            let words = take_words(&mut pieces, 7, &format!("{SETUP}, `len` and a length"))?;
            let length = match words.get(5..) {
                Some(["len", length]) => length
                    .parse::<u16>()
                    .map_err(|_| format!("`{length}` is not a length from 0 to 65535"))?,
                _ => return Err("expected `len` and a length after the index".to_string()),
            };
            let request = parse_request(words.get(..5).unwrap_or(&[]))?;
            UsbEvent::In {
                request,
                length: usize::from(length),
            }
        }
        "out" => {
            let words = take_words(&mut pieces, 5, SETUP)?;
            let request = parse_request(&words)?;
            let data = tokens_from(pieces.by_ref().collect())?;
            return Ok(UsbEvent::Out { request, data });
        }
        "select" => {
            let words = take_words(&mut pieces, 2, "an interface and an alternate setting")?;
            match words.as_slice() {
                [interface, alternate] => UsbEvent::Select {
                    interface: parse_decimal(interface, "an interface number")?,
                    alternate: parse_decimal(alternate, "an alternate setting")?,
                },
                _ => return Err("expected an interface and an alternate setting".to_string()),
            }
        }
        "bulk-in" => {
            let words = take_words(&mut pieces, 3, "an endpoint, `len` and a length")?;
            match words.as_slice() {
                [endpoint, "len", length] => UsbEvent::BulkIn {
                    endpoint: parse_byte(endpoint)?,
                    length: parse_bulk_length(length)?,
                },
                _ => return Err("expected an endpoint, `len` and a length".to_string()),
            }
        }
        "bulk-out" => {
            let words = take_words(&mut pieces, 1, "an endpoint")?;
            let endpoint = match words.as_slice() {
                [endpoint] => parse_byte(endpoint)?,
                _ => return Err("expected an endpoint".to_string()),
            };
            let data = tokens_from(pieces.by_ref().collect())?;
            return Ok(UsbEvent::BulkOut { endpoint, data });
        }
        "clear-halt" => {
            let words = take_words(&mut pieces, 1, "an endpoint")?;
            match words.as_slice() {
                [endpoint] => UsbEvent::ClearHalt {
                    endpoint: parse_byte(endpoint)?,
                },
                _ => return Err("expected an endpoint".to_string()),
            }
        }
        "reset" => UsbEvent::Reset,
        other => {
            return Err(format!(
                "`{other}` is not an action, use in, out, bulk-in, bulk-out, clear-halt, select \
                 or reset"
            ));
        }
    };
    if pieces.next().is_some() {
        return Err(format!("`{action}` takes no more arguments"));
    }
    Ok(event)
}

fn parse_answer(text: &str) -> Result<UsbEvent, String> {
    let mut bytes = Vec::new();
    for piece in pieces(text)? {
        match piece {
            Piece::Text(text) => bytes.extend(text),
            Piece::Word(word) if word.starts_with("..") => {
                return Err("`..` is only allowed in a `>` line".to_string());
            }
            Piece::Word(word) => bytes.push(parse_byte(word)?),
        }
    }
    Ok(UsbEvent::Answer(bytes))
}

enum Directive {
    Identity(UsbIdentity),
    Event(UsbEvent),
}

fn parse_identity_directive(arguments: &[&str]) -> Result<UsbIdentity, String> {
    if arguments.is_empty() {
        return Err("expected `identity 0483:df11` and an optional serial number".to_string());
    }
    parse_identity(arguments)
}

/// `0483:df11`, an optional serial number and the interfaces as `class=fe/01/02`.
fn parse_reopen(arguments: &[&str]) -> Result<UsbEvent, String> {
    let split = arguments
        .iter()
        .position(|word| word.starts_with("class="))
        .unwrap_or(arguments.len());
    let (identity_words, interface_words) = arguments.split_at(split);
    let identity = parse_identity_directive(identity_words)?;
    let mut found = Vec::new();
    for word in interface_words {
        let invalid = || {
            format!(
                "`{word}` is not an interface like class=fe, class=fe/01 or class=fe/01/02, \
                 after the identity and the serial number"
            )
        };
        let parts: Vec<&str> = word
            .strip_prefix("class=")
            .ok_or_else(invalid)?
            .split('/')
            .collect();
        let mut interface = match parts.first() {
            Some(class) => InterfaceFilter::new(parse_byte(class).map_err(|_| invalid())?),
            None => return Err(invalid()),
        };
        match parts.get(1..) {
            Some([]) => {}
            Some([subclass]) => {
                interface = interface.with_subclass(parse_byte(subclass).map_err(|_| invalid())?);
            }
            Some([subclass, protocol]) => {
                interface = interface
                    .with_subclass(parse_byte(subclass).map_err(|_| invalid())?)
                    .with_protocol(parse_byte(protocol).map_err(|_| invalid())?);
            }
            _ => return Err(invalid()),
        }
        found.push(interface);
    }
    Ok(UsbEvent::Reopen {
        identity,
        interfaces: found,
    })
}

fn parse_directive(text: &str, first: bool) -> Result<Directive, String> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let Some((name, arguments)) = words.split_first() else {
        return Err("a `!` line needs a directive".to_string());
    };
    let no_arguments = |event: UsbEvent| {
        if arguments.is_empty() {
            Ok(Directive::Event(event))
        } else {
            Err(format!("`{name}` takes no argument"))
        }
    };
    match *name {
        "identity" if !first => Err("`identity` must be the first line".to_string()),
        "identity" => parse_identity_directive(arguments).map(Directive::Identity),
        "stall" => no_arguments(UsbEvent::Stall),
        "timeout" => no_arguments(UsbEvent::Timeout),
        "disconnect" => no_arguments(UsbEvent::Disconnect),
        "sleep" => match arguments {
            [value] => value
                .parse::<u64>()
                .map(|milliseconds| {
                    Directive::Event(UsbEvent::Sleep(Duration::from_millis(milliseconds)))
                })
                .map_err(|_| format!("`{value}` is not a number of milliseconds")),
            _ => Err("expected `sleep <milliseconds>`".to_string()),
        },
        "reopen" => parse_reopen(arguments).map(Directive::Event),
        "open-fails" => match arguments {
            ["not-found"] => Ok(Directive::Event(UsbEvent::OpenFails(OpenFailure::NotFound))),
            ["not-granted"] => Ok(Directive::Event(UsbEvent::OpenFails(
                OpenFailure::NotGranted,
            ))),
            _ => Err("expected `open-fails not-found` or `open-fails not-granted`".to_string()),
        },
        other => Err(format!("unknown directive `{other}`")),
    }
}

impl UsbTranscript {
    /// Reads a transcript from its text form.
    pub fn parse(text: &str) -> Result<UsbTranscript, TranscriptError> {
        let mut identity = None;
        let mut events = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            let line = index + 1;
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let error = |message: String| TranscriptError { line, message };
            let event = if let Some(rest) = trimmed.strip_prefix('>') {
                parse_host(rest).map_err(error)?
            } else if let Some(rest) = trimmed.strip_prefix('<') {
                parse_answer(rest).map_err(error)?
            } else if let Some(rest) = trimmed.strip_prefix('!') {
                let first = events.is_empty() && identity.is_none();
                match parse_directive(rest, first).map_err(error)? {
                    Directive::Identity(found) => {
                        identity = Some(found);
                        continue;
                    }
                    Directive::Event(event) => event,
                }
            } else {
                return Err(error("a line starts with `>`, `<`, `!` or `#`".to_string()));
            };
            if identity.is_none() {
                return Err(error("the first line must be `! identity`".to_string()));
            }
            events.push(UsbEntry { line, event });
        }
        match identity {
            Some(identity) => Ok(UsbTranscript { identity, events }),
            None => Err(TranscriptError {
                line: 1,
                message: "the transcript has no `! identity` line".to_string(),
            }),
        }
    }
}

fn write_request(formatter: &mut fmt::Formatter<'_>, request: &ControlRequest) -> fmt::Result {
    write!(
        formatter,
        "{} {} {:02x} {:04x} {:04x}",
        kind_name(request.kind),
        recipient_name(request.recipient),
        request.request,
        request.value,
        request.index
    )
}

fn write_tokens(formatter: &mut fmt::Formatter<'_>, data: &[HostToken]) -> fmt::Result {
    for token in data {
        match token {
            HostToken::Byte(byte) => write!(formatter, " {byte:02x}")?,
            HostToken::Any => formatter.write_str(" ..")?,
            HostToken::Count(count) => write!(formatter, " ..{count}")?,
        }
    }
    Ok(())
}

impl fmt::Display for UsbEvent {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UsbEvent::In { request, length } => {
                formatter.write_str("> in ")?;
                write_request(formatter, request)?;
                write!(formatter, " len {length}")
            }
            UsbEvent::Out { request, data } => {
                formatter.write_str("> out ")?;
                write_request(formatter, request)?;
                write_tokens(formatter, data)
            }
            UsbEvent::BulkIn { endpoint, length } => {
                write!(formatter, "> bulk-in {endpoint:02x} len {length}")
            }
            UsbEvent::BulkOut { endpoint, data } => {
                write!(formatter, "> bulk-out {endpoint:02x}")?;
                write_tokens(formatter, data)
            }
            UsbEvent::ClearHalt { endpoint } => write!(formatter, "> clear-halt {endpoint:02x}"),
            UsbEvent::Answer(bytes) => {
                formatter.write_str("<")?;
                for byte in bytes {
                    write!(formatter, " {byte:02x}")?;
                }
                Ok(())
            }
            UsbEvent::Select {
                interface,
                alternate,
            } => write!(formatter, "> select {interface} {alternate}"),
            UsbEvent::Reset => formatter.write_str("> reset"),
            UsbEvent::Sleep(duration) => write!(formatter, "! sleep {}", duration.as_millis()),
            UsbEvent::Stall => formatter.write_str("! stall"),
            UsbEvent::Timeout => formatter.write_str("! timeout"),
            UsbEvent::Disconnect => formatter.write_str("! disconnect"),
            UsbEvent::Reopen {
                identity,
                interfaces,
            } => {
                formatter.write_str("! reopen ")?;
                write_identity(formatter, identity)?;
                for interface in interfaces {
                    write!(formatter, " class={:02x}", interface.class)?;
                    // A protocol without a subclass writes the subclass 00, which a replay
                    // counts for the missing subclass anyway.
                    match (interface.subclass, interface.protocol) {
                        (Some(subclass), Some(protocol)) => {
                            write!(formatter, "/{subclass:02x}/{protocol:02x}")?
                        }
                        (Some(subclass), None) => write!(formatter, "/{subclass:02x}")?,
                        (None, Some(protocol)) => write!(formatter, "/00/{protocol:02x}")?,
                        (None, None) => {}
                    }
                }
                Ok(())
            }
            UsbEvent::OpenFails(OpenFailure::NotFound) => {
                formatter.write_str("! open-fails not-found")
            }
            UsbEvent::OpenFails(OpenFailure::NotGranted) => {
                formatter.write_str("! open-fails not-granted")
            }
        }
    }
}

impl fmt::Display for UsbTranscript {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("! identity ")?;
        write_identity(formatter, &self.identity)?;
        formatter.write_str("\n")?;
        for entry in &self.events {
            writeln!(formatter, "{}", entry.event)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERY_KIND: &str = "# a comment\n\
        ! identity 0483:df11 377A35643238\n\
        > in standard device 06 0200 0000 len 255\n\
        < 09 02 36\n\
        > select 0 1\n\
        > out class interface 01 0000 0000 21 \"AB\" .. 00 ..4\n\
        > out class interface 01 0000 0000\n\
        ! stall\n\
        > in class interface 03 0000 0000 len 6\n\
        <\n\
        ! sleep 100\n\
        ! timeout\n\
        > reset\n\
        ! disconnect\n\
        ! reopen 0483:df11 abc class=03 class=fe/01 class=fe/01/02\n\
        ! open-fails not-found\n\
        ! open-fails not-granted\n\
        > bulk-out 03 0b d1 ..2\n\
        > bulk-out 03\n\
        > bulk-in 84 len 65536\n\
        < 01 02\n\
        > clear-halt 84\n\
        ! stall\n";

    #[test]
    fn parses_every_event_kind() {
        let transcript = UsbTranscript::parse(EVERY_KIND).unwrap();
        assert_eq!(transcript.identity.vendor, 0x0483);
        assert_eq!(
            transcript.identity.serial_number.as_deref(),
            Some("377A35643238")
        );
        let events: Vec<&UsbEvent> = transcript.events.iter().map(|e| &e.event).collect();
        assert_eq!(events.len(), 21);
        assert_eq!(
            *events[0],
            UsbEvent::In {
                request: ControlRequest {
                    kind: RequestKind::Standard,
                    recipient: Recipient::Device,
                    request: 6,
                    value: 0x0200,
                    index: 0,
                },
                length: 255
            }
        );
        assert_eq!(*events[1], UsbEvent::Answer(alloc::vec![9, 2, 0x36]));
        assert_eq!(
            *events[2],
            UsbEvent::Select {
                interface: 0,
                alternate: 1
            }
        );
        match events[3] {
            UsbEvent::Out { request, data } => {
                assert_eq!(request.kind, RequestKind::Class);
                assert_eq!(
                    *data,
                    [
                        HostToken::Byte(0x21),
                        HostToken::Byte(b'A'),
                        HostToken::Byte(b'B'),
                        HostToken::Any,
                        HostToken::Byte(0),
                        HostToken::Count(4)
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(events[4], UsbEvent::Out { data, .. } if data.is_empty()));
        assert_eq!(*events[5], UsbEvent::Stall);
        assert_eq!(*events[7], UsbEvent::Answer(Vec::new()));
        match events[12] {
            UsbEvent::Reopen {
                identity,
                interfaces,
            } => {
                assert_eq!(identity.serial_number.as_deref(), Some("abc"));
                assert_eq!(
                    *interfaces,
                    [
                        InterfaceFilter::new(3),
                        InterfaceFilter::new(0xfe).with_subclass(1),
                        InterfaceFilter::new(0xfe).with_subclass(1).with_protocol(2),
                    ]
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            *events[15],
            UsbEvent::BulkOut {
                endpoint: 3,
                data: alloc::vec![
                    HostToken::Byte(0x0b),
                    HostToken::Byte(0xd1),
                    HostToken::Count(2)
                ]
            }
        );
        assert_eq!(
            *events[16],
            UsbEvent::BulkOut {
                endpoint: 3,
                data: Vec::new()
            }
        );
        assert_eq!(
            *events[17],
            UsbEvent::BulkIn {
                endpoint: 0x84,
                length: 65536
            }
        );
        assert_eq!(*events[19], UsbEvent::ClearHalt { endpoint: 0x84 });
        assert_eq!(*events[20], UsbEvent::Stall);
        // The line numbers count the comments and the identity.
        assert_eq!(transcript.events[0].line, 3);
    }

    #[test]
    fn display_gives_the_text_again() {
        let transcript = UsbTranscript::parse(EVERY_KIND).unwrap();
        let text = transcript.to_string();
        assert_eq!(UsbTranscript::parse(&text).unwrap().events.len(), 21);
        assert!(text.contains("> bulk-out 03 0b d1 ..2\n"), "{text}");
        assert!(text.contains("> bulk-in 84 len 65536\n"), "{text}");
        assert!(text.contains("> clear-halt 84\n"), "{text}");
        let again = UsbTranscript::parse(&text).unwrap();
        let events = |t: &UsbTranscript| -> Vec<UsbEvent> {
            t.events.iter().map(|e| e.event.clone()).collect()
        };
        assert_eq!(events(&again), events(&transcript));
        assert_eq!(again.identity, transcript.identity);
    }

    #[test]
    fn rejects_bad_lines_with_their_number() {
        let header = "! identity 0483:df11\n";
        let cases = [
            ("> in standard device 06 0200 0000 255", "`len`"),
            (
                "> in standard device 06 0200 0000 len 70000",
                "from 0 to 65535",
            ),
            ("> in other device 06 0200 0000 len 1", "not a request kind"),
            ("> in class nowhere 06 0200 0000 len 1", "not a recipient"),
            ("> in class device 6 0200 0000 len 1", "odd number"),
            ("> in class device 06 12345 0000 len 1", "16-bit"),
            (
                "> in class device 06 0200 0000 len 1 extra",
                "no more arguments",
            ),
            ("> out class device 06 0200", "a kind, a recipient"),
            (
                "> out class device 06 0200 0000 .. ",
                "followed by a literal",
            ),
            ("> select 0", "an interface and an alternate"),
            ("> select 0 256", "0 to 255"),
            ("> reset now", "no more arguments"),
            ("> poke", "not an action"),
            ("> bulk-in 84 len 65537", "from 0 to 65536"),
            ("> bulk-in 84 65536", "`len`"),
            ("> bulk-in 4 len 1", "odd number"),
            ("> bulk-in 84 len 1 extra", "no more arguments"),
            ("> bulk-out", "an endpoint"),
            ("> bulk-out 3", "odd number"),
            ("> clear-halt", "an endpoint"),
            ("> clear-halt 84 85", "no more arguments"),
            ("< ..2", "only allowed in a `>` line"),
            ("< 1", "odd number"),
            ("! sleep fast", "milliseconds"),
            ("! identity 0483:df11", "first line"),
            ("! stall now", "takes no argument"),
            ("! reopen 0483:df11 class=fe/1", "not an interface"),
            ("! reopen 0483:df11 class=fe/01/02/03", "not an interface"),
            ("! reopen 0483:df11 class=", "not an interface"),
            ("! reopen 0483:df11 class=fe//02", "not an interface"),
            ("! reopen 0483:df11 class=fe/01 abc", "not an interface"),
            ("! reopen class=fe/01", "expected `identity"),
            ("! reopen class=fe/01 0483:df11 abc", "expected `identity"),
            ("! reopen 0483:df11 class=abc", "not an interface"),
            (
                "! reopen 0483:df11 class=fe/01 class=zz",
                "not an interface",
            ),
            ("! explode", "unknown directive"),
            ("hello", "starts with"),
        ];
        for (line, message) in cases {
            let error = UsbTranscript::parse(&format!("{header}{line}\n")).unwrap_err();
            assert_eq!(error.line, 2, "{line}");
            assert!(error.message.contains(message), "{line}: {}", error.message);
        }
    }

    #[test]
    fn the_identity_comes_first() {
        let error = UsbTranscript::parse("> reset\n! identity 0483:df11\n").unwrap_err();
        assert_eq!(error.line, 1);
        assert!(error.message.contains("`! identity`"), "{}", error.message);
        let error = UsbTranscript::parse("# nothing\n").unwrap_err();
        assert!(
            error.message.contains("no `! identity`"),
            "{}",
            error.message
        );
    }
}
