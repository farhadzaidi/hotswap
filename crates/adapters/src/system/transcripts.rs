//! The end of a session transcript. Transcripts grow for the whole session, so only the tail is read.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use hotswap_engine::ports::{PortError, Transcripts};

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
    async fn tail(&self, path: &Path, bytes: u64) -> Result<Option<Vec<u8>>, PortError> {
        let path = path.to_owned();
        blocking(move || match File::open(&path) {
            Ok(file) => tail(file, bytes)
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

fn tail(mut file: File, bytes: u64) -> io::Result<Vec<u8>> {
    let length = file.metadata()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(bytes)))?;
    let mut tail = Vec::new();
    file.take(bytes).read_to_end(&mut tail)?;
    Ok(tail)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn transcripts(dir: &Path) -> TranscriptFiles {
        TranscriptFiles::new(&dir.join(".codex"))
    }

    #[tokio::test]
    async fn only_the_last_bytes_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        fs::write(&path, b"first line\nsecond line\n").unwrap();
        assert_eq!(
            transcripts(dir.path()).tail(&path, 12).await.unwrap().as_deref(),
            Some(&b"second line\n"[..])
        );
        assert_eq!(
            transcripts(dir.path()).tail(&path, 1024).await.unwrap().as_deref(),
            Some(&b"first line\nsecond line\n"[..])
        );
    }

    #[tokio::test]
    async fn a_missing_transcript_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            transcripts(dir.path())
                .tail(&dir.path().join("gone"), 10)
                .await
                .unwrap(),
            None
        );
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
