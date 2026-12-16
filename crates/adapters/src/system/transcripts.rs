//! Reading session transcripts. Transcripts grow for the whole session, so only a tail is read, what was
//! written after a known point, or the first line.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use hotswap_engine::ports::{PortError, Tail, Transcripts};

use crate::blocking;

pub struct TranscriptFiles {
    codex_rollouts: PathBuf,
}

impl TranscriptFiles {
    pub fn new(codex_home: &Path) -> Self {
        Self {
            codex_rollouts: codex_home.join("sessions"),
        }
    }
}

impl Transcripts for TranscriptFiles {
    async fn tail(&self, path: &Path, bytes: u64) -> Result<Option<Tail>, PortError> {
        read(path, move |length| length.saturating_sub(bytes))
            .await
            .map(|read| read.map(|(bytes, end)| Tail { bytes, end }))
    }

    async fn read_from(&self, path: &Path, from: u64) -> Result<Option<Vec<u8>>, PortError> {
        read(path, move |_| from).await.map(|read| read.map(|(bytes, _)| bytes))
    }

    async fn first_line(&self, path: &Path, bytes: u64) -> Result<Option<Vec<u8>>, PortError> {
        let path = path.to_owned();
        blocking(move || match File::open(&path) {
            Ok(file) => first_line(file, bytes)
                .map(Some)
                .map_err(crate::io_error("read a transcript")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(crate::io_error("open a transcript")(error)),
        })
        .await
    }

    fn codex_rollouts(&self) -> PathBuf {
        self.codex_rollouts.clone()
    }
}

/// The file's first line without its newline, reading no more than `bytes` bytes of it.
fn first_line(file: File, bytes: u64) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    BufReader::new(file.take(bytes)).read_until(b'\n', &mut line)?;
    if line.last() == Some(&b'\n') {
        line.pop();
    }
    Ok(line)
}

/// The transcript from the byte `start` gives for its length to its end, and that length; `None` when it
/// doesn't exist.
async fn read(
    path: &Path,
    start: impl FnOnce(u64) -> u64 + Send + 'static,
) -> Result<Option<(Vec<u8>, u64)>, PortError> {
    let path = path.to_owned();
    blocking(move || match File::open(&path) {
        Ok(file) => read_open(file, start)
            .map(Some)
            .map_err(crate::io_error("read a transcript")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(crate::io_error("open a transcript")(error)),
    })
    .await
}

fn read_open(mut file: File, start: impl FnOnce(u64) -> u64) -> io::Result<(Vec<u8>, u64)> {
    let length = file.metadata()?.len();
    let start = start(length).min(length);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    // A session still writing doesn't move the end this read reports.
    file.take(length - start).read_to_end(&mut bytes)?;
    Ok((bytes, length))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn transcripts(dir: &Path) -> TranscriptFiles {
        TranscriptFiles::new(&dir.join(".codex"))
    }

    #[tokio::test]
    async fn only_the_last_bytes_are_read_with_where_the_transcript_ends() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, b"first line\nsecond line\n").unwrap();
        assert_eq!(
            transcripts(dir.path()).tail(&path, 12).await.unwrap(),
            Some(Tail {
                bytes: b"second line\n".to_vec(),
                end: 23
            })
        );
        assert_eq!(
            transcripts(dir.path()).tail(&path, 1024).await.unwrap(),
            Some(Tail {
                bytes: b"first line\nsecond line\n".to_vec(),
                end: 23
            })
        );
    }

    #[tokio::test]
    async fn a_transcript_is_read_from_a_point_to_its_end() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, b"first line\nsecond line\n").unwrap();
        let transcripts = transcripts(dir.path());
        assert_eq!(
            transcripts.read_from(&path, 11).await.unwrap().as_deref(),
            Some(&b"second line\n"[..])
        );
        assert_eq!(
            transcripts.read_from(&path, 0).await.unwrap().map(|read| read.len()),
            Some(23)
        );
        assert_eq!(
            transcripts.read_from(&path, 99).await.unwrap().as_deref(),
            Some(&b""[..])
        );
    }

    #[tokio::test]
    async fn only_the_first_line_is_read_up_to_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rollout.jsonl");
        fs::write(&path, b"first line\nsecond line\n").unwrap();
        let transcripts = transcripts(dir.path());
        assert_eq!(
            transcripts.first_line(&path, 1024).await.unwrap().as_deref(),
            Some(&b"first line"[..])
        );
        assert_eq!(
            transcripts.first_line(&path, 5).await.unwrap().as_deref(),
            Some(&b"first"[..])
        );
        let unended = dir.path().join("unended.jsonl");
        fs::write(&unended, b"only line").unwrap();
        assert_eq!(
            transcripts.first_line(&unended, 1024).await.unwrap().as_deref(),
            Some(&b"only line"[..])
        );
    }

    #[tokio::test]
    async fn a_missing_transcript_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        assert_eq!(transcripts(dir.path()).tail(&gone, 10).await.unwrap(), None);
        assert_eq!(transcripts(dir.path()).read_from(&gone, 0).await.unwrap(), None);
        assert_eq!(transcripts(dir.path()).first_line(&gone, 10).await.unwrap(), None);
    }

    #[test]
    fn codex_keeps_its_rollouts_in_the_sessions_folder_of_its_home() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            transcripts(dir.path()).codex_rollouts(),
            dir.path().join(".codex/sessions")
        );
    }
}
