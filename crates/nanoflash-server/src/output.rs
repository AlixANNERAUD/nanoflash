//! The output file of a run, its record index and the readers that follow it.
//!
//! The command writes each record to the file `output.ndjson` of the run, one line for each
//! record, then publishes the new record count and byte length. A reader reads the file up to the
//! published length only, so that it never sees half a line. A reader never makes the command
//! wait: the command writes to a file, and the readers read the same file.
//!
//! The file has no index of its own. The writer keeps, in memory, the byte offset of every
//! [`CHECKPOINT_INTERVAL`]th record. To find record `n`, a reader starts at the checkpoint
//! before it and skips at most `CHECKPOINT_INTERVAL - 1` lines.
//!
//! [`OutputWriter::append`] writes to the file synchronously, on the thread of the task that
//! calls it. It assumes a local and healthy disk: a write to a disk that hangs (a network
//! file system that does not answer) blocks that thread. The directory of the runs must be on a
//! local disk.

use crate::run::{Progress, Run};
use bytes::Bytes;
use futures_util::Stream;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, BufReader};
use tokio::sync::watch;

/// The index keeps the offset of one record in this number of records.
pub const CHECKPOINT_INTERVAL: u64 = 1024;

/// How long a followed response stays silent before the server writes an empty line.
///
/// A proxy that waits 60 seconds for the next bytes (the default of nginx) keeps the connection.
/// An empty line is not a record: it has no index, and the readers of the output skip it.
pub const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// The most bytes that a follower reads at once.
const READ_CHUNK: u64 = 64 * 1024;

/// Where the output of a run goes, and how long it can grow.
pub struct OutputFile {
    /// The path of the file.
    pub path: PathBuf,
    /// The largest length of the output that [`OutputWriter::append`] writes.
    pub maximum: u64,
}

/// The writing end of the output file of a run.
///
/// The writes are synchronous: a line is a few bytes in the cache of the file system, and a
/// task that needs the thread of the runtime for a blocking pool would cost more than the
/// write. A flood of output (a line for each few bytes) must not slow the command.
pub struct OutputWriter {
    /// `None` once the run is finished: a finished run holds no file.
    file: Option<File>,
    /// The most bytes that [`OutputWriter::append`] writes.
    maximum: u64,
    /// An append passed `maximum`: no later [`OutputWriter::append`] writes, so that a short
    /// line never follows a line that was dropped.
    over: bool,
    records: u64,
    length: u64,
    /// The offset of the record `k * CHECKPOINT_INTERVAL`, at index `k`.
    checkpoints: Vec<u64>,
    /// A failed write left bytes in the file that the server could not remove.
    broken: bool,
    /// A write failed: no later [`OutputWriter::append`] writes, so that the output has no
    /// record after a record that was lost.
    failed: bool,
}

impl OutputWriter {
    /// Create the output file `path`. Only the user of the server can read it. `maximum` is the
    /// largest length of the output that [`OutputWriter::append`] writes.
    pub fn create(path: &Path, maximum: u64) -> io::Result<OutputWriter> {
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        Ok(OutputWriter {
            file: Some(options.open(path)?),
            maximum,
            over: false,
            records: 0,
            length: 0,
            checkpoints: Vec::new(),
            broken: false,
            failed: false,
        })
    }

    pub fn checkpoints(&self) -> &[u64] {
        &self.checkpoints
    }

    /// Close the file: the output is complete. Later appends fail.
    pub fn close(&mut self) {
        self.file = None;
    }

    /// The largest length of the output that [`OutputWriter::append`] writes.
    pub fn maximum(&self) -> u64 {
        self.maximum
    }

    /// Append one record, then publish it through `progress`. `line` is one whole line: it ends
    /// with a line end, and has no other one. A line that would make the output longer than the
    /// maximum is not written: the answer is [`Appended::OverLimit`], and so is the answer to
    /// every later call. After a write that failed, every later call fails and writes nothing.
    pub fn append(
        &mut self,
        line: &[u8],
        progress: &watch::Sender<Progress>,
    ) -> io::Result<Appended> {
        if self.failed {
            return Err(io::Error::other("an earlier write to the output failed"));
        }
        let size = u64::try_from(line.len()).unwrap_or(u64::MAX);
        if self.over || self.length.saturating_add(size) > self.maximum {
            self.over = true;
            return Ok(Appended::OverLimit);
        }
        self.write(line, progress).map(|()| Appended::Written)
    }

    /// Append one record that the maximum does not limit: the last records of the server. The
    /// output is longer than the maximum by these records at most.
    pub fn append_last(
        &mut self,
        line: &[u8],
        progress: &watch::Sender<Progress>,
    ) -> io::Result<()> {
        self.write(line, progress)
    }

    fn write(&mut self, line: &[u8], progress: &watch::Sender<Progress>) -> io::Result<()> {
        let whole = line
            .len()
            .checked_sub(1)
            .is_some_and(|last| line.iter().position(|&byte| byte == b'\n') == Some(last));
        if !whole {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a record is one line with a line end at its end",
            ));
        }
        let Some(file) = self.file.as_mut() else {
            return Err(io::Error::other("the output is closed"));
        };
        if self.broken {
            return Err(io::Error::other(
                "the output file holds bytes of a failed write",
            ));
        }
        if let Err(error) = file.write_all(line) {
            // Part of the line can be in the file. A later line would follow it, and readers
            // would see the two as one: cut the file back to the last whole line.
            if file.set_len(self.length).is_err() {
                self.broken = true;
            }
            self.failed = true;
            return Err(error);
        }
        if self.records.is_multiple_of(CHECKPOINT_INTERVAL) {
            self.checkpoints.push(self.length);
        }
        self.records = self.records.saturating_add(1);
        self.length = self
            .length
            .saturating_add(u64::try_from(line.len()).unwrap_or(u64::MAX));
        let (records, length) = (self.records, self.length);
        progress.send_modify(|progress| {
            progress.records = records;
            progress.length = length;
        });
        Ok(())
    }
}

/// What [`OutputWriter::append`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appended {
    /// The line is in the file.
    Written,
    /// The line would pass the maximum, so the file does not have it.
    OverLimit,
}

/// The byte offset of the record `record` in the output file `path`, from the `checkpoints` of
/// its writer: the offset where the record starts, or the end of the last whole line when the
/// file has fewer records.
pub async fn offset_of(path: &Path, checkpoints: &[u64], record: u64) -> io::Result<u64> {
    let index = record / CHECKPOINT_INTERVAL;
    // After the last checkpoint, count from it: the record has no checkpoint of its own yet.
    let (first, offset) = match usize::try_from(index)
        .ok()
        .and_then(|index| checkpoints.get(index))
    {
        Some(&offset) => (index.saturating_mul(CHECKPOINT_INTERVAL), offset),
        None => match checkpoints.last() {
            Some(&offset) => {
                let last = u64::try_from(checkpoints.len().saturating_sub(1)).unwrap_or(u64::MAX);
                (last.saturating_mul(CHECKPOINT_INTERVAL), offset)
            }
            None => return Ok(0),
        },
    };
    let mut skip = record.saturating_sub(first);
    if skip == 0 {
        return Ok(offset);
    }
    let mut file = tokio::fs::File::open(path).await?;
    file.seek(io::SeekFrom::Start(offset)).await?;
    let mut reader = BufReader::new(file);
    // The offset after the last line that was counted.
    let mut position = offset;
    // The offset of the start of the buffer.
    let mut start = offset;
    while skip > 0 {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            break;
        }
        let length = buffer.len();
        for (index, &byte) in buffer.iter().enumerate() {
            if byte == b'\n' {
                skip = skip.saturating_sub(1);
                position = start
                    .saturating_add(u64::try_from(index).unwrap_or(u64::MAX))
                    .saturating_add(1);
                if skip == 0 {
                    break;
                }
            }
        }
        start = start.saturating_add(u64::try_from(length).unwrap_or(u64::MAX));
        reader.consume(length);
    }
    Ok(position)
}

/// The bytes of the output of `run` from the record `from`, as the writer publishes them. With
/// `follow`, the stream waits for new records until the run is finished, and sends one empty line
/// each time that `keep_alive` passes without a write. Without `follow`, the stream ends once it
/// has sent what the writer had published when it asked.
///
/// The stream reads up to the published length only. Before each read it takes the progress
/// with `borrow_and_update`, and it waits with `changed()` after: an update that arrives between
/// the two is not lost.
pub fn follow(
    run: Arc<Run>,
    from: u64,
    follow: bool,
    keep_alive: Duration,
) -> impl Stream<Item = io::Result<Bytes>> + Send + 'static {
    let follower = Follower {
        progress: run.progress(),
        run,
        from,
        follow,
        keep_alive,
        file: None,
        position: 0,
        ended: false,
    };
    futures_util::stream::unfold(follower, Follower::next)
}

struct Follower {
    run: Arc<Run>,
    progress: watch::Receiver<Progress>,
    from: u64,
    follow: bool,
    keep_alive: Duration,
    /// The output file, opened at the first read, at `position`.
    file: Option<tokio::fs::File>,
    /// The offset of the next byte to send.
    position: u64,
    /// The stream ended, or failed.
    ended: bool,
}

impl Follower {
    async fn next(mut self) -> Option<(io::Result<Bytes>, Follower)> {
        if self.ended {
            return None;
        }
        match self.read().await {
            Ok(Some(chunk)) => Some((Ok(chunk), self)),
            Ok(None) => None,
            Err(error) => {
                self.ended = true;
                Some((Err(error), self))
            }
        }
    }

    /// The next bytes, or `None` at the end of the stream.
    async fn read(&mut self) -> io::Result<Option<Bytes>> {
        loop {
            let progress = *self.progress.borrow_and_update();
            if self.file.is_none() {
                let path = self.run.output_path();
                let offset = offset_of(path, &self.run.checkpoints(), self.from).await?;
                let mut file = tokio::fs::File::open(path).await?;
                file.seek(io::SeekFrom::Start(offset)).await?;
                self.position = offset;
                self.file = Some(file);
            }
            let Some(file) = self.file.as_mut() else {
                return Ok(None);
            };
            if self.position < progress.length {
                let wanted = progress
                    .length
                    .saturating_sub(self.position)
                    .min(READ_CHUNK);
                // At most READ_CHUNK bytes.
                let mut buffer = vec![0; usize::try_from(wanted).unwrap_or(0)];
                file.read_exact(&mut buffer).await?;
                self.position = self.position.saturating_add(wanted);
                return Ok(Some(Bytes::from(buffer)));
            }
            if progress.finished || !self.follow {
                return Ok(None);
            }
            // A wait that stays silent for `keep_alive` becomes one empty line.
            match tokio::time::timeout(self.keep_alive, self.progress.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return Ok(None),
                Err(_) => return Ok(Some(Bytes::from_static(b"\n"))),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run::Outcome;
    use crate::testing;
    use futures_util::StreamExt;

    /// The line of record `index`: lines of different lengths.
    fn line(index: u64) -> String {
        let padding = "x".repeat(usize::try_from(index % 37).unwrap());
        format!("{{\"record\":{index},\"padding\":\"{padding}\"}}\n")
    }

    /// The next chunk of `stream`, when it comes within `wait`.
    async fn next_within<S>(
        stream: &mut S,
        wait: Duration,
    ) -> Result<Bytes, tokio::time::error::Elapsed>
    where
        S: Stream<Item = io::Result<Bytes>> + Unpin,
    {
        tokio::time::timeout(wait, stream.next())
            .await
            .map(|chunk| chunk.unwrap().unwrap())
    }

    async fn read_all(run: &Arc<Run>, from: u64) -> Vec<u8> {
        let mut stream = std::pin::pin!(follow(Arc::clone(run), from, false, KEEP_ALIVE));
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        bytes
    }

    #[tokio::test]
    async fn records_are_found_from_every_index() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let mut all = String::new();
        // The byte offset of each record, and the end.
        let mut offsets = Vec::new();
        for index in 0..3000 {
            offsets.push(all.len());
            let record = line(index);
            all.push_str(&record);
            assert!(matches!(
                run.append(record.as_bytes()),
                crate::run::Append::Written
            ));
        }
        offsets.push(all.len());
        assert_eq!(run.progress().borrow().records, 3000);
        assert_eq!(run.checkpoints().len(), 3);
        for from in 0..=3000 {
            let expected = &all.as_bytes()[offsets[usize::try_from(from).unwrap()]..];
            assert_eq!(read_all(&run, from).await, expected, "from {from}");
        }
        // Past the last record: nothing, and no error.
        assert!(read_all(&run, 3001).await.is_empty());
        assert!(read_all(&run, u64::MAX).await.is_empty());
    }

    #[tokio::test]
    async fn a_follower_gets_new_records_and_the_end() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let follower = tokio::spawn({
            let run = Arc::clone(&run);
            async move {
                let mut stream = std::pin::pin!(follow(run, 0, true, KEEP_ALIVE));
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    bytes.extend_from_slice(&chunk.unwrap());
                }
                bytes
            }
        });
        // The follower waits: the output is empty and the run is not finished.
        tokio::task::yield_now().await;
        assert!(!follower.is_finished());
        run.append(b"{\"a\":1}\n");
        run.append(b"{\"a\":2}\n");
        run.finish(Outcome {
            exit_code: Some(0),
            stop: None,
        });
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(5), follower)
            .await
            .expect("the follower did not end")
            .unwrap();
        assert_eq!(bytes, b"{\"a\":1}\n{\"a\":2}\n");
        // A follower of a finished run gets what is left and ends at once.
        assert_eq!(read_all(&run, 1).await, b"{\"a\":2}\n");
        let mut stream = std::pin::pin!(follow(Arc::clone(&run), 0, true, KEEP_ALIVE));
        let mut bytes = Vec::new();
        while let Some(chunk) =
            tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
                .await
                .expect("a follower of a finished run waited")
        {
            bytes.extend_from_slice(&chunk.unwrap());
        }
        assert_eq!(bytes, b"{\"a\":1}\n{\"a\":2}\n");
    }

    /// A followed response that stays silent for 15 s gets one empty line. The empty line is not a
    /// record: it has no index, and a reader that asks for the records after the first one gets the
    /// second.
    #[tokio::test(start_paused = true)]
    async fn keep_alive_after_fifteen_seconds_of_silence() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let mut stream = std::pin::pin!(follow(Arc::clone(&run), 0, true, KEEP_ALIVE));
        assert!(
            next_within(&mut stream, Duration::from_millis(14_900))
                .await
                .is_err()
        );
        assert_eq!(
            next_within(&mut stream, Duration::from_millis(200))
                .await
                .unwrap(),
            "\n"
        );
        run.append(b"{\"a\":1}\n");
        assert_eq!(
            next_within(&mut stream, Duration::from_millis(1))
                .await
                .unwrap(),
            "{\"a\":1}\n"
        );
        // A record starts the silence again.
        assert!(
            next_within(&mut stream, Duration::from_millis(14_900))
                .await
                .is_err()
        );
        assert_eq!(
            next_within(&mut stream, Duration::from_millis(200))
                .await
                .unwrap(),
            "\n"
        );
        run.append(b"{\"a\":2}\n");
        assert_eq!(
            next_within(&mut stream, Duration::from_millis(1))
                .await
                .unwrap(),
            "{\"a\":2}\n"
        );
        // The empty lines have no index: the records after the first are the second one.
        assert_eq!(read_all(&run, 1).await, b"{\"a\":2}\n");
        // A response that does not follow, and one of a finished run, never waits.
        run.finish(Outcome {
            exit_code: Some(0),
            stop: None,
        });
        let mut ended = std::pin::pin!(follow(Arc::clone(&run), 2, true, KEEP_ALIVE));
        assert!(
            tokio::time::timeout(Duration::from_millis(1), ended.next())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn the_published_length_ends_on_a_line_end() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        let progress = run.progress();
        for index in 0..50 {
            run.append(line(index).as_bytes());
            let published = *progress.borrow();
            assert_eq!(published.records, index + 1);
            let content = std::fs::read(run.output_path()).unwrap();
            let length = usize::try_from(published.length).unwrap();
            assert_eq!(content.get(length.wrapping_sub(1)), Some(&b'\n'));
            assert_eq!(content.len(), length);
        }
    }

    #[test]
    fn the_maximum_limits_the_output_but_not_the_last_records() {
        let directory = testing::directory();
        let path = directory.path().join("output.ndjson");
        let (progress, _receiver) = watch::channel(Progress::default());
        let mut writer = OutputWriter::create(&path, 20).unwrap();
        assert_eq!(writer.maximum(), 20);
        // Two lines of 10 bytes fill the maximum exactly.
        assert_eq!(
            writer.append(b"123456789\n", &progress).unwrap(),
            Appended::Written
        );
        assert_eq!(
            writer.append(b"123456789\n", &progress).unwrap(),
            Appended::Written
        );
        assert_eq!(progress.borrow().length, 20);
        // The next line is over the maximum, and so is a short line after it: the output never
        // has a line that follows a dropped one.
        assert_eq!(
            writer.append(b"1\n", &progress).unwrap(),
            Appended::OverLimit
        );
        assert_eq!(
            writer.append(b"\n", &progress).unwrap(),
            Appended::OverLimit
        );
        // The last records of the server are written.
        writer.append_last(b"last\n", &progress).unwrap();
        assert_eq!(
            *progress.borrow(),
            Progress {
                records: 3,
                length: 25,
                finished: false
            }
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "123456789\n123456789\nlast\n"
        );
    }

    /// A write that fails publishes nothing and leaves the output as it was. `/dev/full` fails
    /// every write with "no space left on the device".
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_write_reports_a_failure() {
        let directory = testing::directory();
        let run = testing::run_in(
            directory.path(),
            "run",
            "exit 0\n",
            OutputFile {
                path: PathBuf::from("/dev/full"),
                maximum: testing::MAXIMUM_OUTPUT_SIZE,
            },
        );
        assert!(matches!(
            run.append(b"{\"a\":1}\n"),
            crate::run::Append::Failed(_)
        ));
        assert!(matches!(
            run.append_last(b"{\"a\":1}\n"),
            crate::run::Append::Failed(_)
        ));
        assert_eq!(*run.progress().borrow(), Progress::default());
    }

    /// After a failed write, `append` writes nothing, even when the disk works again, and
    /// `append_last` still writes. `/dev/full` fails the first write, then the file is replaced
    /// by a healthy one and the failed cut is undone, as a cut of a full disk succeeds.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_append_is_final_but_the_last_records_are_written() {
        let directory = testing::directory();
        let path = directory.path().join("output.ndjson");
        let (progress, _receiver) = watch::channel(Progress::default());
        let mut writer = OutputWriter::create(&path, 1000).unwrap();
        writer.file = Some(
            std::fs::OpenOptions::new()
                .write(true)
                .open("/dev/full")
                .unwrap(),
        );
        assert!(writer.append(b"1\n", &progress).is_err());
        writer.file = Some(
            std::fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap(),
        );
        writer.broken = false;

        assert!(writer.append(b"2\n", &progress).is_err());
        assert_eq!(progress.borrow().records, 0);
        writer.append_last(b"last\n", &progress).unwrap();
        assert_eq!(progress.borrow().records, 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "last\n");
    }

    #[test]
    fn a_record_is_one_line() {
        let directory = testing::directory();
        let run = testing::run(directory.path(), "run", "exit 0\n");
        for line in [&b"no line end"[..], b"two\nlines\n", b"\n\n", b""] {
            assert!(
                matches!(run.append(line), crate::run::Append::Failed(_)),
                "{line:?}"
            );
        }
        assert_eq!(*run.progress().borrow(), Progress::default());
    }
}
