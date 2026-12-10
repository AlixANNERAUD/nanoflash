//! The stream of a connection, with a limit on the time of a blocked write.
//!
//! A client that does not read its response fills the buffers of the connection, and the write
//! of the server stays pending. [`WriteLimit`] fails such a write after a limit. The server then
//! drops the connection, and nothing else waits for that client: the run of the response has no
//! connection, and its command writes to a file.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::Sleep;

/// A stream whose writes and flushes fail with [`io::ErrorKind::TimedOut`] when one of them stays
/// pending for the limit. A write that makes progress starts the count again.
pub struct WriteLimit<S> {
    stream: S,
    limit: Duration,
    /// Armed when a write or a flush returns `Pending`, cleared when one returns `Ready`.
    timer: Option<Pin<Box<Sleep>>>,
}

impl<S> WriteLimit<S> {
    pub fn new(stream: S, limit: Duration) -> WriteLimit<S> {
        WriteLimit {
            stream,
            limit,
            timer: None,
        }
    }

    /// Apply the limit to the result `poll` of a write or a flush.
    fn guard<T>(
        &mut self,
        context: &mut Context<'_>,
        poll: Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        if poll.is_ready() {
            self.timer = None;
            return poll;
        }
        let limit = self.limit;
        let timer = self
            .timer
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(limit)));
        match timer.as_mut().poll(context) {
            Poll::Ready(()) => {
                self.timer = None;
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "the client did not read the response",
                )))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WriteLimit<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_read(context, buffer)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WriteLimit<S> {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.stream).poll_write(context, buffer);
        this.guard(context, poll)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffers: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.stream).poll_write_vectored(context, buffers);
        this.guard(context, poll)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let poll = Pin::new(&mut this.stream).poll_flush(context);
        this.guard(context, poll)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::time::Instant;

    #[tokio::test(start_paused = true)]
    async fn a_write_that_stays_pending_fails_after_the_limit() {
        // Nobody reads the other end: the buffer of 64 bytes fills and the write stays pending.
        let (stream, _unread) = tokio::io::duplex(64);
        let mut stream = WriteLimit::new(stream, Duration::from_secs(1));
        let start = Instant::now();
        let error = stream.write_all(&[0; 1024]).await.unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        assert_eq!(start.elapsed(), Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_write_that_progresses_does_not_fail() {
        let (stream, mut other) = tokio::io::duplex(64);
        let mut stream = WriteLimit::new(stream, Duration::from_secs(1));
        let reader = tokio::spawn(async move {
            let mut received = Vec::new();
            other.read_to_end(&mut received).await.unwrap();
            received.len()
        });
        stream.write_all(&vec![7; 1024 * 1024]).await.unwrap();
        stream.shutdown().await.unwrap();
        assert_eq!(reader.await.unwrap(), 1024 * 1024);
    }
}
