//! The upload of a firmware image: the body of a request, written to a file.

use crate::problem::{Problem, ProblemType};
use axum::body::Body;
use futures_util::StreamExt;
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::time::Instant;

/// What `receive` read.
#[derive(Debug)]
pub struct Received {
    /// The number of bytes of the image.
    pub size: u64,
    /// The first bytes of the image, at most [`HEAD_LENGTH`], to find its format.
    pub head: Vec<u8>,
}

/// The number of bytes the server reads to find the format of an image.
const HEAD_LENGTH: usize = 16;

/// Write the body into `writer`, at most `maximum` bytes, before `deadline`. The whole image must
/// arrive before the deadline, and each part within `client_timeout`.
pub async fn receive<W: AsyncWrite + Unpin>(
    body: Body,
    writer: &mut W,
    maximum: u64,
    deadline: Instant,
    client_timeout: Duration,
) -> Result<Received, Problem> {
    let storage_error = |failure: std::io::Error| {
        eprintln!("cannot write an image: {failure}");
        Problem::new(
            ProblemType::ServerFailure,
            "the server cannot store the image",
        )
    };
    let mut stream = body.into_data_stream();
    let mut size: u64 = 0;
    let mut head: Vec<u8> = Vec::with_capacity(HEAD_LENGTH);
    loop {
        let part_deadline = deadline.min(Instant::now() + client_timeout);
        let data = match tokio::time::timeout_at(part_deadline, stream.next()).await {
            Err(_) => {
                return Err(Problem::new(
                    ProblemType::ImageTooSlow,
                    "the image did not arrive in time",
                ));
            }
            Ok(None) => break,
            Ok(Some(Err(failure))) => {
                return Err(Problem::new(
                    ProblemType::BadParameter,
                    format!("cannot read the image: {failure}"),
                ));
            }
            Ok(Some(Ok(data))) => data,
        };
        size = size.saturating_add(u64::try_from(data.len()).unwrap_or(u64::MAX));
        if size > maximum {
            return Err(too_large(maximum));
        }
        let missing = HEAD_LENGTH.saturating_sub(head.len());
        head.extend_from_slice(data.get(..missing.min(data.len())).unwrap_or_default());
        writer.write_all(&data).await.map_err(storage_error)?;
    }
    writer.flush().await.map_err(storage_error)?;
    if size == 0 {
        return Err(Problem::new(
            ProblemType::EmptyImage,
            "the request has no image",
        ));
    }
    Ok(Received { size, head })
}

/// The error for an image that is larger than `maximum` bytes.
pub fn too_large(maximum: u64) -> Problem {
    Problem::new(
        ProblemType::ImageTooLarge,
        format!(
            "the image is larger than the maximum of {}",
            nanoflash::quantity::format(maximum)
        ),
    )
}

/// The name of the image file, from its first bytes. The name tells `nanoflash run` the format:
/// `image.elf` for an ELF file, `image.hex` for Intel HEX, `image.bin` for anything else.
pub fn image_name(head: &[u8]) -> &'static str {
    // A record of Intel HEX starts with ':', the length, the address and the type: at least 8
    // hexadecimal digits.
    let intel_hex = head.first() == Some(&b':')
        && head
            .get(1..9)
            .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
    if head.starts_with(b"\x7fELF") {
        "image.elf"
    } else if intel_hex {
        "image.hex"
    } else {
        "image.bin"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_names() {
        assert_eq!(image_name(b"\x7fELF\x01\x01\x01"), "image.elf");
        assert_eq!(image_name(b":10000000"), "image.hex");
        assert_eq!(image_name(b":1000"), "image.bin");
        assert_eq!(image_name(b"\x00\x00\x04\x20"), "image.bin");
    }
}
