//! Finds defmt frames among the text of a serial port and decodes them with `defmt-decoder`.
//!
//! A firmware that prints text and defmt frames on one serial port frames each defmt frame as
//! `esp-println` does: the two bytes `ff 00`, the rzcobs encoded frame, and one byte `00`. The
//! rzcobs encoding never contains a zero byte, so the next `00` ends the frame. Every other byte
//! is text.

use crate::guard::guarded;
use defmt_decoder::{Encoding, Locations, Table};

/// The longest frame that is decoded, without its final zero byte. A longer frame is malformed.
///
/// A defmt frame is short: it holds the index of a statement and the values of its arguments.
/// The limit also bounds the nesting of the formats in a frame, which `defmt-decoder` decodes
/// recursively (see [`DefmtDecoder::decode`]).
const MAXIMUM_FRAME_LENGTH: usize = 4096;

/// A frame of at most this length is decoded on the current thread. A longer frame is decoded on
/// a thread with a stack of `LARGE_STACK_SIZE` bytes. The nesting of the formats in a short frame
/// is too shallow to overflow the stack of the current thread, even in a build without
/// optimisation.
const SHORT_FRAME_LENGTH: usize = 64;

/// The stack of the thread that decodes a long frame. One level of nested format needs several
/// kibibytes in a build without optimisation, and a frame nests about 3000 levels at most. The
/// longest frame needs between 16 and 32 MiB in that build.
///
/// Measured with a table of three statements: the statement 2 prints one nested format `{=?}`,
/// the statement 3 prints one nested format `{=?}` again, so it nests in itself, and the statement
/// 4 prints a `u8`. The frame is `02 00`, then `03 00` for each level, then `04 00 15`. Every group
/// of 7 raw bytes has a zero byte, so rzcobs packs about 3 raw bytes for each encoded byte pair,
/// and 4096 encoded bytes hold about 3150 levels. A real firmware nests far less.
const LARGE_STACK_SIZE: usize = 64 * 1024 * 1024;

/// The byte that starts the two bytes of the start of a frame.
const MARKER: u8 = 0xff;

/// The byte after the marker, and the byte that ends a frame.
const SEPARATOR: u8 = 0x00;

/// What the decoder found in the bytes it received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    /// Bytes outside any frame.
    Text(Vec<u8>),
    /// A frame that was decoded.
    Frame(DefmtFrame),
    /// A frame that could not be decoded.
    Malformed,
}

/// A decoded defmt frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefmtFrame {
    /// The level of the message (`trace`, `debug`, `info`, `warn` or `error`), if it has one.
    pub level: Option<String>,
    /// The formatted message.
    pub message: String,
    /// The timestamp of the device, formatted, if the firmware defines one.
    pub device_timestamp: Option<String>,
    /// The source file of the statement, if the ELF file has debug information for it.
    pub file: Option<String>,
    /// The line of the statement, if the ELF file has debug information for it.
    pub line: Option<u32>,
    /// The module of the statement, if the ELF file has debug information for it.
    pub module: Option<String>,
}

/// Where the decoder is in the byte stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Outside a frame.
    Text,
    /// After a `ff` byte: it starts a frame if a `00` byte follows.
    Marker,
    /// Inside a frame, after `ff 00`.
    Frame,
    /// In a frame that was too long: the bytes up to the next `00` are dropped.
    Discard,
}

/// Separates text from defmt frames in a stream of bytes and decodes the frames.
pub struct DefmtDecoder {
    table: Table,
    locations: Locations,
    state: State,
    frame: Vec<u8>,
}

impl DefmtDecoder {
    /// Reads the defmt table of the ELF file `elf`. Returns `None` when the file has no defmt
    /// section.
    ///
    /// The framing needs the rzcobs encoding, which never contains a zero byte. The raw encoding
    /// is refused.
    pub fn new(elf: &[u8]) -> Result<Option<DefmtDecoder>, String> {
        // The crates that read the ELF file index it in places. A panic becomes an error.
        let read = aligned(elf, |elf| {
            guarded(|| {
                let Some(table) = Table::parse(elf).map_err(|error| format!("{error:#}"))? else {
                    return Ok(None);
                };
                let locations = table
                    .get_locations(elf)
                    .map_err(|error| format!("{error:#}"))?;
                Ok(Some((table, locations)))
            })
            .unwrap_or_else(|| Err("the file is malformed".to_string()))
        })
        .and_then(|result| result);
        let Some((table, locations)) =
            read.map_err(|error| format!("cannot read the defmt table of the ELF file: {error}"))?
        else {
            return Ok(None);
        };
        if table.encoding() != Encoding::Rzcobs {
            return Err(format!(
                "the defmt frames of the ELF file use the {:?} encoding: only the rzcobs encoding \
                 can be separated from the text",
                table.encoding()
            ));
        }
        Ok(Some(DefmtDecoder {
            table,
            locations,
            state: State::Text,
            frame: Vec::new(),
        }))
    }

    /// Feeds bytes from the device. Returns the text and the frames that these bytes complete,
    /// in order. A byte that may start a frame is kept until the next call decides.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let mut text = Vec::new();
        for &byte in bytes {
            match self.state {
                State::Text => {
                    if byte == MARKER {
                        self.state = State::Marker;
                    } else {
                        text.push(byte);
                    }
                }
                State::Marker => match byte {
                    SEPARATOR => {
                        flush(&mut text, &mut pieces);
                        self.frame.clear();
                        self.state = State::Frame;
                    }
                    // The kept byte is text. This one may start a frame.
                    MARKER => text.push(MARKER),
                    _ => {
                        text.push(MARKER);
                        text.push(byte);
                        self.state = State::Text;
                    }
                },
                State::Frame => {
                    if byte == SEPARATOR {
                        pieces.push(self.decode());
                        self.frame.clear();
                        self.state = State::Text;
                    } else if self.frame.len() >= MAXIMUM_FRAME_LENGTH {
                        pieces.push(Piece::Malformed);
                        self.frame.clear();
                        self.state = State::Discard;
                    } else {
                        self.frame.push(byte);
                    }
                }
                State::Discard => {
                    if byte == SEPARATOR {
                        self.state = State::Text;
                    }
                }
            }
        }
        flush(&mut text, &mut pieces);
        pieces
    }

    /// Ends the stream. Returns the byte that was kept, as text, and a frame that was not
    /// finished, as malformed.
    pub fn finish(&mut self) -> Vec<Piece> {
        let state = std::mem::replace(&mut self.state, State::Text);
        self.frame.clear();
        match state {
            State::Marker => vec![Piece::Text(vec![MARKER])],
            State::Frame => vec![Piece::Malformed],
            State::Text | State::Discard => Vec::new(),
        }
    }

    /// Decodes the frame in the buffer.
    ///
    /// `defmt-decoder` decodes the nested formats of a frame, and prints them, by recursive calls
    /// without a depth limit. A frame of `MAXIMUM_FRAME_LENGTH` bytes nests about 3000 levels,
    /// which overflows the stack of the monitor in a build without optimisation. A frame that is
    /// longer than `SHORT_FRAME_LENGTH` therefore runs on a thread with a large stack. The stack
    /// is memory that the system maps and fills only when it is used. A shorter frame cannot nest
    /// deeply enough to need it, and most frames are shorter, so they run on the current thread.
    fn decode(&self) -> Piece {
        let decoded = if self.frame.len() <= SHORT_FRAME_LENGTH {
            self.decode_frame()
        } else {
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .stack_size(LARGE_STACK_SIZE)
                    .spawn_scoped(scope, || self.decode_frame())
                    .ok()
                    .and_then(|thread| thread.join().ok())
                    .flatten()
            })
        };
        decoded.map_or(Piece::Malformed, Piece::Frame)
    }

    /// Decodes the frame in the buffer on the current thread. Returns `None` for a frame that
    /// cannot be decoded.
    fn decode_frame(&self) -> Option<DefmtFrame> {
        // `guarded` catches panics only. In `defmt-decoder` 1.2.0 an allocation failure aborts the
        // process: the count of a `{=[?]}` argument is read from the frame and goes to
        // `Vec::with_capacity` before any element is read. A stack overflow aborts it too (see
        // `decode`). `MAXIMUM_FRAME_LENGTH` and the large stack bound the recursion, but nothing
        // here bounds the size of the allocation.
        let decoded = guarded(|| {
            // A new stream decoder for each frame: a frame that fails leaves nothing behind.
            let mut stream = self.table.new_stream_decoder();
            stream.received(&self.frame);
            stream.received(&[SEPARATOR]);
            let frame = stream.decode().ok()?;
            let location = self.locations.get(&frame.index());
            Some(DefmtFrame {
                level: frame.level().map(|level| level.as_str().to_string()),
                message: frame.display_message().to_string(),
                device_timestamp: frame
                    .display_timestamp()
                    .map(|timestamp| timestamp.to_string()),
                file: location.map(|location| location.file.display().to_string()),
                line: location.and_then(|location| u32::try_from(location.line).ok()),
                module: location.map(|location| location.module.clone()),
            })
        });
        decoded.flatten()
    }
}

/// Calls `body` with the bytes of `elf` at an address that is a multiple of 8.
///
/// The `object` crate of `defmt-decoder` refuses an ELF file at another address: it reads the
/// headers in place. A file read from a file system has this address in practice, but the type
/// `[u8]` does not guarantee it.
fn aligned<T>(elf: &[u8], body: impl FnOnce(&[u8]) -> T) -> Result<T, String> {
    const ALIGNMENT: usize = 8;
    let offset = elf.as_ptr().align_offset(ALIGNMENT);
    if offset == 0 {
        return Ok(body(elf));
    }
    let mut buffer: Vec<u8> = Vec::new();
    let size = elf
        .len()
        .checked_add(ALIGNMENT)
        .ok_or("the ELF file is too large")?;
    buffer
        .try_reserve_exact(size)
        .map_err(|_| format!("not enough memory for the ELF file of {} bytes", elf.len()))?;
    buffer.resize(size, 0);
    let offset = buffer.as_ptr().align_offset(ALIGNMENT);
    let end = offset
        .checked_add(elf.len())
        .filter(|end| *end <= buffer.len())
        .ok_or("the ELF file cannot be aligned")?;
    buffer[offset..end].copy_from_slice(elf);
    Ok(body(&buffer[offset..end]))
}

/// Moves the collected text into `pieces`.
fn flush(text: &mut Vec<u8>, pieces: &mut Vec<Piece>) {
    if !text.is_empty() {
        pieces.push(Piece::Text(std::mem::take(text)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const APPLICATION_ELF: &[u8] =
        include_bytes!("../../../nanoflash/tests/images/application.elf");

    /// The format string of the statement of the fixture. Its symbol is at the index 1.
    const INFO_SYMBOL: &str = r#"{"package":"fixture","tag":"defmt_info","data":"temperature {=u8}","disambiguator":"1","crate_name":"fixture"}"#;

    /// The rzcobs encoding of the frame `temperature 21`.
    ///
    /// The raw frame is the index 1 as a little-endian `u16` (`01 00`) and the byte 21 (`15`).
    /// rzcobs writes the non-zero bytes `01` and `15`, then one byte whose bits tell which of the
    /// next seven bytes are zero: bit 1 for the zero in the index, bits 3 to 6 for the padding
    /// of the last group. `(0b000_0010 | 0xff << 3) & 0x7f` is `7a`.
    const FRAME: [u8; 3] = [0x01, 0x15, 0x7a];

    /// Appends zero bytes until the length of `bytes` is a multiple of 4.
    fn pad(bytes: &mut Vec<u8>) {
        while !bytes.len().is_multiple_of(4) {
            bytes.push(0);
        }
    }

    /// An ELF32 relocatable file for ARM with the symbols that `defmt-decoder` reads: the
    /// section `.defmt` of two bytes, the format string of the statement at the index 1 and the
    /// wire format version and the encoding as absolute symbols.
    ///
    /// Written by hand, not with the `write` feature of the `object` crate: that feature adds a
    /// hash map crate with the Zlib licence to the dependencies, which `deny.toml` does not allow.
    fn elf(version: &str, encoding: &str) -> Vec<u8> {
        elf_with(version, encoding, &[INFO_SYMBOL])
    }

    /// Like [`elf`], with the format strings `statements`. The statement `n` has the index `n + 1`.
    fn elf_with(version: &str, encoding: &str, statements: &[&str]) -> Vec<u8> {
        const SHT_PROGBITS: u32 = 1;
        const SHT_SYMTAB: u32 = 2;
        const SHT_STRTAB: u32 = 3;
        const SHN_ABS: u16 = 0xfff1;
        const GLOBAL_OBJECT: u8 = 0x11;

        // The names of the symbols. The first byte is the empty name.
        let version = format!("_defmt_version_ = {version}");
        let encoding = format!("_defmt_encoding_ = {encoding}");
        let mut strings = vec![0u8];
        let mut name_offsets = Vec::new();
        let names = statements
            .iter()
            .copied()
            .chain([version.as_str(), encoding.as_str()]);
        for name in names {
            name_offsets.push(u32::try_from(strings.len()).unwrap());
            strings.extend_from_slice(name.as_bytes());
            strings.push(0);
        }
        // The names of the sections.
        let mut section_names = vec![0u8];
        let mut section_name_offsets = Vec::new();
        for name in [".defmt", ".symtab", ".strtab", ".shstrtab"] {
            section_name_offsets.push(u32::try_from(section_names.len()).unwrap());
            section_names.extend_from_slice(name.as_bytes());
            section_names.push(0);
        }
        // The symbol table: the null symbol, then (name, value, size, info, section).
        let mut symbols = vec![0u8; 16];
        let mut entries = Vec::new();
        for (index, offset) in name_offsets.iter().take(statements.len()).enumerate() {
            entries.push((*offset, u32::try_from(index + 1).unwrap(), 1u16));
        }
        entries.push((name_offsets[statements.len()], 0, SHN_ABS));
        entries.push((name_offsets[statements.len() + 1], 0, SHN_ABS));
        for (name, value, section) in entries {
            symbols.extend_from_slice(&name.to_le_bytes());
            symbols.extend_from_slice(&value.to_le_bytes());
            symbols.extend_from_slice(&0u32.to_le_bytes());
            symbols.push(GLOBAL_OBJECT);
            symbols.push(0);
            symbols.extend_from_slice(&section.to_le_bytes());
        }

        let mut file = vec![0u8; 52];
        let place = |file: &mut Vec<u8>, data: &[u8]| {
            pad(file);
            let offset = u32::try_from(file.len()).unwrap();
            file.extend_from_slice(data);
            (offset, u32::try_from(data.len()).unwrap())
        };
        let defmt = place(&mut file, &vec![0; statements.len() + 1]);
        let symbol_table = place(&mut file, &symbols);
        let string_table = place(&mut file, &strings);
        let section_name_table = place(&mut file, &section_names);
        pad(&mut file);
        let header_offset = u32::try_from(file.len()).unwrap();

        // (name, type, offset, size, link, info, entry size)
        let sections = [
            (0, 0, 0, 0, 0, 0, 0),
            (
                section_name_offsets[0],
                SHT_PROGBITS,
                defmt.0,
                defmt.1,
                0,
                0,
                0,
            ),
            (
                section_name_offsets[1],
                SHT_SYMTAB,
                symbol_table.0,
                symbol_table.1,
                3,
                1,
                16,
            ),
            (
                section_name_offsets[2],
                SHT_STRTAB,
                string_table.0,
                string_table.1,
                0,
                0,
                0,
            ),
            (
                section_name_offsets[3],
                SHT_STRTAB,
                section_name_table.0,
                section_name_table.1,
                0,
                0,
                0,
            ),
        ];
        for (name, kind, offset, size, link, info, entry_size) in sections {
            for value in [name, kind, 0, 0, offset, size, link, info, 1, entry_size] {
                file.extend_from_slice(&u32::to_le_bytes(value));
            }
        }

        // The header: identification, type 1 (relocatable), machine 40 (ARM), version 1, the
        // offset of the section headers, the sizes of the structures and the section counts.
        let mut header = Vec::new();
        header.extend_from_slice(&[0x7f, b'E', b'L', b'F', 1, 1, 1, 0]);
        header.extend_from_slice(&[0; 8]);
        header.extend_from_slice(&1u16.to_le_bytes());
        header.extend_from_slice(&40u16.to_le_bytes());
        header.extend_from_slice(&1u32.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
        header.extend_from_slice(&header_offset.to_le_bytes());
        header.extend_from_slice(&0u32.to_le_bytes());
        for value in [52u16, 0, 0, 40, 5, 4] {
            header.extend_from_slice(&value.to_le_bytes());
        }
        file[..header.len()].copy_from_slice(&header);
        file
    }

    fn fixture() -> Vec<u8> {
        elf("4", "rzcobs")
    }

    fn decoder() -> DefmtDecoder {
        DefmtDecoder::new(&fixture()).unwrap().unwrap()
    }

    fn framed(frame: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0xff, 0x00];
        bytes.extend_from_slice(frame);
        bytes.push(0x00);
        bytes
    }

    fn temperature() -> Piece {
        Piece::Frame(DefmtFrame {
            level: Some("info".into()),
            message: "temperature 21".into(),
            device_timestamp: None,
            file: None,
            line: None,
            module: None,
        })
    }

    fn text(bytes: &[u8]) -> Piece {
        Piece::Text(bytes.to_vec())
    }

    /// Joins the neighbouring text pieces, which a split input cuts at other places.
    fn merged(pieces: Vec<Piece>) -> Vec<Piece> {
        let mut result: Vec<Piece> = Vec::new();
        for piece in pieces {
            match (result.last_mut(), piece) {
                (Some(Piece::Text(last)), Piece::Text(next)) => last.extend(next),
                (_, piece) => result.push(piece),
            }
        }
        result
    }

    fn push_all(decoder: &mut DefmtDecoder, chunks: &[&[u8]]) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for chunk in chunks {
            pieces.extend(decoder.push(chunk));
        }
        pieces.extend(decoder.finish());
        merged(pieces)
    }

    #[test]
    fn text_and_frames_are_separated() {
        let mut bytes = b"boot\n".to_vec();
        bytes.extend(framed(&FRAME));
        bytes.extend(b"after\n");
        let pieces = push_all(&mut decoder(), &[&bytes]);
        assert_eq!(
            pieces,
            vec![text(b"boot\n"), temperature(), text(b"after\n")]
        );
    }

    #[test]
    fn frames_split_across_reads() {
        let mut bytes = b"boot\n".to_vec();
        bytes.extend(framed(&FRAME));
        bytes.extend(b"after\n");
        let chunks: Vec<&[u8]> = bytes.chunks(1).collect();
        let pieces = push_all(&mut decoder(), &chunks);
        assert_eq!(
            pieces,
            vec![text(b"boot\n"), temperature(), text(b"after\n")]
        );
    }

    #[test]
    fn malformed_frames_are_reported() {
        let mut bytes = vec![0xff, 0x00, 0x01, 0x02, 0x03, 0x00];
        bytes.extend(b"text\n");
        bytes.extend(framed(&FRAME));
        let pieces = push_all(&mut decoder(), &[&bytes]);
        assert_eq!(
            pieces,
            vec![Piece::Malformed, text(b"text\n"), temperature()]
        );
    }

    #[test]
    fn a_frame_with_an_unknown_index_is_malformed() {
        // The index 2 is not in the table.
        let pieces = push_all(&mut decoder(), &[&framed(&[0x02, 0x7e])]);
        assert_eq!(pieces, vec![Piece::Malformed]);
    }

    #[test]
    fn an_empty_frame_is_malformed() {
        let pieces = push_all(&mut decoder(), &[&[0xff, 0x00, 0x00]]);
        assert_eq!(pieces, vec![Piece::Malformed]);
    }

    #[test]
    fn a_ff_byte_that_does_not_start_a_frame_is_text() {
        let pieces = push_all(&mut decoder(), &[b"a\xffb", b"\xff\xff\x00".as_slice()]);
        // `ff ff 00`: the first `ff` is text, the second starts a frame that never ends.
        assert_eq!(pieces, vec![text(b"a\xffb\xff"), Piece::Malformed]);
    }

    #[test]
    fn a_kept_byte_is_text_when_the_stream_ends() {
        let mut decoder = decoder();
        assert_eq!(decoder.push(b"x\xff"), vec![text(b"x")]);
        assert_eq!(decoder.finish(), vec![text(b"\xff")]);
        assert_eq!(decoder.push(b"y"), vec![text(b"y")]);
    }

    #[test]
    fn a_frame_that_is_not_finished_does_not_leak_into_the_next_stream() {
        let mut decoder = decoder();
        assert_eq!(decoder.push(&[0xff, 0x00, 0x01, 0x15]), Vec::new());
        assert_eq!(decoder.finish(), vec![Piece::Malformed]);
        assert_eq!(decoder.push(&framed(&FRAME)), vec![temperature()]);
    }

    #[test]
    fn a_frame_that_is_too_long_is_malformed_and_dropped() {
        let mut bytes = vec![0xff, 0x00];
        bytes.resize(2 + 4097, 0x41);
        bytes.push(0x00);
        bytes.extend(b"after\n");
        bytes.extend(framed(&FRAME));
        let pieces = push_all(&mut decoder(), &[&bytes]);
        assert_eq!(
            pieces,
            vec![Piece::Malformed, text(b"after\n"), temperature()]
        );
    }

    #[test]
    fn a_frame_that_is_too_long_is_reported_before_its_end() {
        // The decoder does not wait for the final zero byte to give up on a long frame.
        let mut bytes = vec![0xff, 0x00];
        bytes.resize(2 + 4097, 0x41);
        assert_eq!(decoder().push(&bytes), vec![Piece::Malformed]);
    }

    #[test]
    fn a_frame_of_the_maximum_length_waits_for_its_end_then_is_malformed() {
        let mut bytes = vec![0xff, 0x00];
        bytes.resize(2 + 4096, 0x41);
        // The bytes are not a frame of the table, but the decoder tries.
        assert_eq!(decoder().push(&bytes), Vec::new());
        bytes.push(0x00);
        let pieces = push_all(&mut decoder(), &[&bytes]);
        assert_eq!(pieces, vec![Piece::Malformed]);
    }

    /// rzcobs writes each group of 7 raw bytes as its non-zero bytes and one byte that tells which
    /// of the 7 bytes are zero. A group without a zero byte needs another form, which this function
    /// does not write: every group of `raw` has a zero byte.
    fn rzcobs_encode(raw: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in raw.chunks(7) {
            let mut control = 0u8;
            for i in 0..7 {
                // The group is read from its last byte; missing bytes are zero.
                let byte = chunk.get(6 - i).copied().unwrap_or(0);
                if byte == 0 {
                    control |= 1 << (6 - i);
                }
            }
            assert_ne!(control, 0);
            out.extend(chunk.iter().copied().filter(|byte| *byte != 0));
            out.push(control);
        }
        out
    }

    /// A table where the statement 2 prints one nested format, the statement 3 prints one nested
    /// format again, and the statement 4 prints a `u8`.
    fn nested_decoder() -> DefmtDecoder {
        let statement = |tag: &str, data: &str, index: u32| {
            format!(
                r#"{{"package":"fixture","tag":"{tag}","data":"{data}","disambiguator":"{index}","crate_name":"fixture"}}"#
            )
        };
        let top = statement("defmt_info", "{=?}", 2);
        let recursive = statement("defmt_derived", "{=?}", 3);
        let leaf = statement("defmt_derived", "{=u8}", 4);
        let elf = elf_with("4", "rzcobs", &[INFO_SYMBOL, &top, &recursive, &leaf]);
        DefmtDecoder::new(&elf).unwrap().unwrap()
    }

    /// The raw frame of the statement 2 with `depth` levels of nested format, as rzcobs.
    ///
    /// The raw frame has a zero byte in every group of 7 bytes, as [`rzcobs_encode`] needs.
    fn nested_frame(depth: usize) -> Vec<u8> {
        let mut raw = vec![2, 0];
        for _ in 0..depth {
            raw.extend_from_slice(&[3, 0]);
        }
        raw.extend_from_slice(&[4, 0, 21]);
        rzcobs_encode(&raw)
    }

    #[test]
    fn a_frame_of_the_maximum_length_with_nested_formats_is_decoded() {
        // The longest nesting that fits in a frame. `defmt-decoder` recurses once for each level.
        // The depth is high enough to overflow a stack of 2 MiB in a build without optimisation.
        let frame = nested_frame(3150);
        assert!(frame.len() <= MAXIMUM_FRAME_LENGTH, "{}", frame.len());
        assert!(frame.len() > MAXIMUM_FRAME_LENGTH - 200, "{}", frame.len());
        let pieces = nested_decoder().push(&framed(&frame));
        let [Piece::Frame(decoded)] = pieces.as_slice() else {
            panic!("{pieces:?}");
        };
        assert_eq!(decoded.message, "21");
    }

    #[test]
    fn elf_without_table() {
        let result = DefmtDecoder::new(APPLICATION_ELF);
        assert!(matches!(result, Ok(None)), "{:?}", result.err());
    }

    #[test]
    fn the_address_of_the_file_does_not_matter() {
        let file = fixture();
        for shift in 0..8 {
            let mut buffer = vec![0u8; shift];
            buffer.extend_from_slice(&file);
            let result = DefmtDecoder::new(&buffer[shift..]);
            assert!(
                matches!(result, Ok(Some(_))),
                "shift {shift}: {:?}",
                result.err()
            );
        }
    }

    #[test]
    fn a_file_that_is_not_an_elf_is_an_error() {
        let error = DefmtDecoder::new(b"not an ELF file").err().unwrap();
        assert!(error.contains("defmt"), "{error}");
    }

    #[test]
    fn an_unknown_wire_format_version_is_an_error() {
        let error = DefmtDecoder::new(&elf("9", "rzcobs")).err().unwrap();
        assert!(error.contains("version"), "{error}");
    }

    #[test]
    fn the_raw_encoding_is_refused() {
        let error = DefmtDecoder::new(&elf("4", "raw")).err().unwrap();
        assert!(error.contains("rzcobs"), "{error}");
    }

    #[test]
    fn a_truncated_elf_does_not_panic() {
        let file = fixture();
        for length in 0..file.len() {
            let _ = DefmtDecoder::new(&file[..length]);
        }
    }

    /// The committed fixture of the tests of the command is the file that this module writes.
    /// `NANOFLASH_WRITE_FIXTURES=1 cargo test -p nanoflash-cli defmt` writes it again.
    #[test]
    fn the_committed_fixture_is_current() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/images/defmt.elf");
        if std::env::var_os("NANOFLASH_WRITE_FIXTURES").is_some() {
            std::fs::write(&path, fixture()).unwrap();
        }
        let committed = std::fs::read(&path).unwrap_or_else(|error| {
            panic!(
                "cannot read {}: {error}; run the tests with NANOFLASH_WRITE_FIXTURES=1",
                path.display()
            )
        });
        assert!(
            committed == fixture(),
            "{} is out of date; run the tests with NANOFLASH_WRITE_FIXTURES=1",
            path.display()
        );
    }

    fn stream_bytes() -> impl Strategy<Value = Vec<u8>> {
        prop::collection::vec(
            prop_oneof![
                Just(0xffu8),
                Just(0x00u8),
                Just(0x01u8),
                Just(0x15u8),
                Just(0x7au8),
                any::<u8>()
            ],
            0..4096,
        )
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic(bytes in stream_bytes()) {
            let mut decoder = decoder();
            let _ = decoder.push(&bytes);
            let _ = decoder.finish();
        }

        #[test]
        fn bytes_without_a_marker_are_text(
            bytes in prop::collection::vec(0x00u8..0xff, 0..4096)
        ) {
            let mut decoder = decoder();
            let pieces = merged(decoder.push(&bytes));
            if bytes.is_empty() {
                prop_assert!(pieces.is_empty());
            } else {
                prop_assert_eq!(pieces, vec![Piece::Text(bytes)]);
            }
        }

        #[test]
        fn the_split_of_the_input_does_not_change_the_pieces(
            bytes in stream_bytes(),
            sizes in prop::collection::vec(1usize..64, 1..64),
        ) {
            let whole = push_all(&mut decoder(), &[&bytes]);
            let mut chunks: Vec<&[u8]> = Vec::new();
            let mut rest = bytes.as_slice();
            for size in sizes.iter().cycle() {
                if rest.is_empty() {
                    break;
                }
                let (head, tail) = rest.split_at((*size).min(rest.len()));
                chunks.push(head);
                rest = tail;
            }
            let split = push_all(&mut decoder(), &chunks);
            prop_assert_eq!(whole, split);
        }
    }
}
