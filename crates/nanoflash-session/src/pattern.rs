//! A regular expression and what it found.

use crate::Error;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use regex_automata::meta::{self, Regex};
use regex_automata::util::syntax;

/// The largest compiled size of a pattern, in bytes. It bounds the memory that a pattern from an
/// untrusted script can use.
const SIZE_LIMIT: usize = 256 * 1024;
/// The deepest nesting of groups that a pattern may have.
const NEST_LIMIT: u32 = 32;
/// The most memory of the lazy DFA of a search, in bytes.
const CACHE_LIMIT: usize = 256 * 1024;

/// Why the engine refused a pattern. Its own text names only the number of the pattern.
fn reason(error: &meta::BuildError) -> String {
    if let Some(limit) = error.size_limit() {
        return alloc::format!("it compiles to more than {limit} bytes");
    }
    match error.syntax_error() {
        Some(syntax) => syntax.to_string(),
        None => error.to_string(),
    }
}

/// A regular expression, compiled once and used for many searches.
///
/// The syntax is the one of the [`regex`](https://docs.rs/regex) crate without its Unicode
/// support. The pattern matches bytes: `.` matches any byte but `\n`, `\d`, `\w`, `\s` and `\b`
/// are ASCII classes, a class such as `[é]` is refused, and a literal non-ASCII character outside
/// a class matches its UTF-8 bytes. Look-around and back references are not supported. A search
/// takes time proportional to the product of the size of the text and the size of the pattern at
/// the most, and it never backtracks without bound.
#[derive(Debug, Clone)]
pub struct Pattern {
    source: String,
    regex: Regex,
}

/// The place of a match in a text and of its groups.
pub(crate) struct Hit {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) groups: Vec<Option<(usize, usize)>>,
}

impl Pattern {
    /// Compiles `source`.
    pub fn new(source: &str) -> Result<Pattern, Error> {
        let syntax = syntax::Config::new()
            .unicode(false)
            .utf8(false)
            .nest_limit(NEST_LIMIT);
        let configuration = meta::Config::new()
            .nfa_size_limit(Some(SIZE_LIMIT))
            .hybrid_cache_capacity(CACHE_LIMIT)
            // The text of a device is bytes, and may not be valid UTF-8.
            .utf8_empty(false);
        let regex = Regex::builder()
            .configure(configuration)
            .syntax(syntax)
            .build(source)
            .map_err(|error| Error::Pattern {
                pattern: source.to_string(),
                message: reason(&error),
            })?;
        Ok(Pattern {
            source: source.to_string(),
            regex,
        })
    }

    /// The text of the pattern, as it was given to [`Pattern::new`].
    pub fn as_str(&self) -> &str {
        &self.source
    }

    fn hit(captures: &regex_automata::util::captures::Captures) -> Option<Hit> {
        let whole = captures.get_match()?;
        let groups = (1..captures.group_len())
            .map(|index| captures.get_group(index).map(|span| (span.start, span.end)))
            .collect();
        Some(Hit {
            start: whole.start(),
            end: whole.end(),
            groups,
        })
    }

    /// The first match in `text`.
    pub(crate) fn first(&self, text: &[u8]) -> Option<Hit> {
        self.regex
            .captures_iter(text)
            .next()
            .and_then(|captures| Pattern::hit(&captures))
    }

    /// The last of the matches that do not overlap, taken from the start of `text`.
    pub(crate) fn last(&self, text: &[u8]) -> Option<Hit> {
        self.regex
            .captures_iter(text)
            .last()
            .and_then(|captures| Pattern::hit(&captures))
    }
}

/// What a pattern found in the text of the device.
///
/// The text is the bytes of the device, decoded as UTF-8: a byte sequence that is not valid
/// becomes U+FFFD.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    /// The text that came before the match, since the last match of the session.
    pub before: String,
    /// The text that the pattern matched.
    pub matched: String,
    /// The text of each group of the pattern, in order. A group that did not take part in the
    /// match is `None`.
    pub groups: Vec<Option<String>>,
}

/// The text of `bytes[start..end]`, with U+FFFD for the bytes that are not UTF-8.
fn lossy(bytes: &[u8], start: usize, end: usize) -> String {
    String::from_utf8_lossy(bytes.get(start..end).unwrap_or_default()).into_owned()
}

impl Match {
    /// The match at `hit` in `text`.
    pub(crate) fn from_hit(text: &[u8], hit: &Hit) -> Match {
        Match {
            before: lossy(text, 0, hit.start),
            matched: lossy(text, hit.start, hit.end),
            groups: hit
                .groups
                .iter()
                .map(|group| group.map(|(start, end)| lossy(text, start, end)))
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    #[test]
    fn a_pattern_that_is_not_valid_is_refused_with_its_text() {
        let error = Pattern::new("(unclosed").unwrap_err();
        match &error {
            Error::Pattern { pattern, .. } => assert_eq!(pattern, "(unclosed"),
            other => panic!("expected a pattern error, got {other:?}"),
        }
        assert!(error.to_string().contains("\"(unclosed\""), "{error}");
        assert!(error.to_string().contains("unclosed group"), "{error}");
    }

    #[test]
    fn classes_are_ascii_and_a_unicode_class_is_refused() {
        let digits = Pattern::new(r"\d+").unwrap();
        let hit = digits.first("a٣٤ 42 ".as_bytes()).unwrap();
        // The Arabic-Indic digits are not matched: the first match is "42".
        assert_eq!(&"a٣٤ 42 ".as_bytes()[hit.start..hit.end], b"42");
        assert!(Pattern::new("[é]").is_err());
        // A literal non-ASCII character outside a class matches its bytes.
        let accent = Pattern::new("caf\u{e9}").unwrap();
        assert!(accent.first("un caf\u{e9}".as_bytes()).is_some());
    }

    #[test]
    fn a_pattern_that_compiles_to_too_much_is_refused() {
        let error = Pattern::new("((a{100}){100}){100}").unwrap_err();
        assert!(
            error.to_string().contains("more than 262144 bytes"),
            "{error}"
        );
    }

    #[test]
    fn groups_are_given_in_order() {
        let pattern = Pattern::new(r"(\w+)=(\d+)(x)?").unwrap();
        let text = b"boot id=42 done";
        let hit = pattern.first(text).unwrap();
        let found = Match::from_hit(text, &hit);
        assert_eq!(found.before, "boot ");
        assert_eq!(found.matched, "id=42");
        assert_eq!(
            found.groups,
            [Some("id".to_string()), Some("42".to_string()), None]
        );
    }
}
