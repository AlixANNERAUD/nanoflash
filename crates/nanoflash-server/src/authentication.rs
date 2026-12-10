//! Tokens: their SHA-256 digests, and the `Authorization: Bearer` header.
//!
//! The configuration holds only the digest of each token. The server computes the digest of the
//! token of a request and compares it with the digest of every client in constant time.

use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

/// A SHA-256 digest.
pub type Digest = [u8; 32];

/// The SHA-256 digest of `token`.
pub fn digest(token: &[u8]) -> Digest {
    Sha256::digest(token).into()
}

/// The digest as 64 lowercase hexadecimal characters.
pub fn format_digest(digest: &Digest) -> String {
    hex::encode(digest)
}

/// Read 64 hexadecimal characters, in lowercase or uppercase.
pub fn parse_digest(text: &str) -> Option<Digest> {
    if text.len() != 64 {
        return None;
    }
    let mut digest = [0; 32];
    hex::decode_to_slice(text, &mut digest).ok()?;
    Some(digest)
}

/// Whether two digests are equal. The time does not depend on where they differ.
pub fn digests_equal(left: &Digest, right: &Digest) -> bool {
    bool::from(left.ct_eq(right))
}

/// The index of the digest in `digests` that is equal to `digest`. Every digest is compared, so
/// that the time does not tell which one matched.
pub fn find(digests: impl Iterator<Item = Digest>, digest: &Digest) -> Option<usize> {
    let mut found = None;
    for (index, candidate) in digests.enumerate() {
        if digests_equal(&candidate, digest) && found.is_none() {
            found = Some(index);
        }
    }
    found
}

/// The token of an `Authorization` header value: `Bearer <token>`, the scheme in any case. The
/// token must not be empty and must not contain white space.
pub fn bearer_token(header: &[u8]) -> Option<&[u8]> {
    let (scheme, token) = header.split_at_checked(7)?;
    if !scheme.eq_ignore_ascii_case(b"Bearer ") {
        return None;
    }
    let token = token.trim_ascii();
    if token.is_empty() || token.iter().any(u8::is_ascii_whitespace) {
        return None;
    }
    Some(token)
}

/// The token that `hash-token` reads: the text without the white space around it.
pub fn token_of_input(input: &[u8]) -> Option<&[u8]> {
    let token = input.trim_ascii();
    (!token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn digest_of_a_token() {
        assert_eq!(
            format_digest(&digest(b"secret")),
            "2bb80d537b1da3e38bd30361aa855686bde0eacd7162fef6a25fe97bf527a25b"
        );
    }

    #[test]
    fn digest_text() {
        let digest = digest(b"secret");
        assert_eq!(parse_digest(&format_digest(&digest)), Some(digest));
        assert_eq!(
            parse_digest(&format_digest(&digest).to_ascii_uppercase()),
            Some(digest)
        );
        assert_eq!(parse_digest("abc"), None);
        assert_eq!(parse_digest(&"g".repeat(64)), None);
    }

    #[test]
    fn digest_text_refuses_odd_and_long_texts() {
        assert_eq!(parse_digest(&"a".repeat(63)), None);
        assert_eq!(parse_digest(&"a".repeat(65)), None);
        assert_eq!(parse_digest(&format!("{}+", "a".repeat(63))), None);
    }

    #[test]
    fn bearer() {
        assert_eq!(bearer_token(b"Bearer abc"), Some(&b"abc"[..]));
        assert_eq!(bearer_token(b"bearer abc"), Some(&b"abc"[..]));
        assert_eq!(bearer_token(b"Bearer "), None);
        assert_eq!(bearer_token(b"Bearer a b"), None);
        assert_eq!(bearer_token(b"Basic abc"), None);
        assert_eq!(bearer_token(b"Bear"), None);
    }

    #[test]
    fn find_compares_every_digest() {
        let digests = [digest(b"one"), digest(b"two"), digest(b"three")];
        assert_eq!(find(digests.into_iter(), &digest(b"two")), Some(1));
        assert_eq!(find(digests.into_iter(), &digest(b"four")), None);
    }
}
