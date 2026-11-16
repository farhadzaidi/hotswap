//! Claude Code's own files about its sessions, in either config: the status files
//! (`sessions/<pid>.json`), background sessions' job records (`jobs/<job ID>/state.json`), and its
//! background process's `daemon.status.json`.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use hotswap_core::model::{JobId, SessionId};
use hotswap_core::remote::command::Config;
use hotswap_engine::ports::{ClaudeSessions, JobRecord, PortError, SessionFile};
use serde::Deserialize;

use crate::{blocking, files, io_error};

pub struct SessionFiles {
    yours: PathBuf,
    remote: PathBuf,
}

impl SessionFiles {
    /// The files of your own config, in `yours`, and of the remote config, in `remote`.
    pub(crate) fn new(yours: PathBuf, remote: PathBuf) -> Self {
        Self { yours, remote }
    }

    fn folder(&self, config: Config) -> PathBuf {
        match config {
            Config::Yours => self.yours.clone(),
            Config::Remote => self.remote.clone(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fields {
    session_id: SessionId,
    name: Option<String>,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    status: String,
    bridge_session_id: Option<String>,
    cwd: Option<PathBuf>,
    job_id: Option<JobId>,
}

/// The fields of a job record hotswap reads.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct JobFields {
    session_id: SessionId,
    #[serde(default)]
    respawn_flags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DaemonStatus {
    supervisor_pid: Option<u32>,
}

impl ClaudeSessions for SessionFiles {
    async fn list(&self, config: Config) -> Result<Vec<SessionFile>, PortError> {
        let dir = self.folder(config).join("sessions");
        blocking(move || read_sessions(&dir)).await
    }

    async fn job(&self, config: Config, job: &JobId) -> Result<Option<JobRecord>, PortError> {
        // A job ID is hex; anything else would name another file.
        let job = job.as_str();
        if job.is_empty() || !job.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Ok(None);
        }
        let path = self.folder(config).join("jobs").join(job).join("state.json");
        blocking(move || {
            let Some(bytes) = files::read_optional(&path).map_err(io_error("read a job record"))? else {
                return Ok(None);
            };
            let fields: JobFields =
                serde_json::from_slice(&bytes).map_err(|error| PortError::new(format!("a job record: {error}")))?;
            Ok(Some(JobRecord {
                session_id: fields.session_id,
                respawn_flags: fields.respawn_flags,
            }))
        })
        .await
    }

    async fn background_process(&self, config: Config) -> Result<Option<u32>, PortError> {
        let path = self.folder(config).join("daemon.status.json");
        blocking(move || {
            let Some(bytes) = files::read_optional(&path).map_err(io_error("read daemon.status.json"))? else {
                return Ok(None);
            };
            // A file Claude Code is writing right now may not parse yet; the next check reads it again.
            Ok(serde_json::from_slice::<DaemonStatus>(&bytes)
                .ok()
                .and_then(|status| status.supervisor_pid))
        })
        .await
    }
}

fn read_sessions(dir: &Path) -> Result<Vec<SessionFile>, PortError> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(io_error("list Claude Code's sessions")(error)),
    };
    let mut sessions: Vec<SessionFile> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension()? != "json" {
                return None;
            }
            let pid = path.file_stem()?.to_str()?.parse().ok()?;
            // A file Claude Code is writing right now may not parse yet; it shows up next time.
            let fields: Fields = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            Some(SessionFile {
                pid,
                session_id: fields.session_id,
                name: fields.name,
                kind: fields.kind,
                status: fields.status,
                // An empty connection is how a disconnect is recorded.
                bridge_session_id: fields.bridge_session_id.filter(|id| !id.is_empty()),
                cwd: fields.cwd,
                job_id: fields.job_id,
            })
        })
        .collect();
    sessions.sort_by_key(|session| session.pid);
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(home: &Path) -> SessionFiles {
        SessionFiles::new(home.join(".claude"), home.join("remote"))
    }

    #[tokio::test]
    async fn no_sessions_folder_means_no_sessions() {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(files(home.path()).list(Config::Yours).await.unwrap(), []);
        assert_eq!(files(home.path()).list(Config::Remote).await.unwrap(), []);
    }

    #[tokio::test]
    async fn each_status_file_is_a_session_keyed_by_its_pid() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(".claude/sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("4242.json"),
            r#"{"pid":4242,"sessionId":"s1","cwd":"/w","kind":"interactive","status":"idle","name":"fix","bridgeSessionId":"b1"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("17.json"),
            r#"{"sessionId":"s2","kind":"sdk-cli","status":"busy","bridgeSessionId":""}"#,
        )
        .unwrap();
        fs::write(dir.join("99.json"), r#"{"sessionId":"#).unwrap();
        fs::write(dir.join("notes.txt"), "x").unwrap();

        let sessions = files(home.path()).list(Config::Yours).await.unwrap();

        assert_eq!(
            sessions,
            [
                SessionFile {
                    pid: 17,
                    session_id: "s2".into(),
                    name: None,
                    kind: "sdk-cli".into(),
                    status: "busy".into(),
                    bridge_session_id: None,
                    cwd: None,
                    job_id: None,
                },
                SessionFile {
                    pid: 4242,
                    session_id: "s1".into(),
                    name: Some("fix".into()),
                    kind: "interactive".into(),
                    status: "idle".into(),
                    bridge_session_id: Some("b1".into()),
                    cwd: Some(PathBuf::from("/w")),
                    job_id: None,
                },
            ]
        );
    }

    #[tokio::test]
    async fn the_remote_configs_sessions_are_its_own() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("remote/sessions");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("7.json"), r#"{"sessionId":"r1","status":"idle"}"#).unwrap();
        let remote = files(home.path()).list(Config::Remote).await.unwrap();
        assert_eq!(remote.len(), 1);
        assert_eq!(remote[0].session_id, "r1");
        assert_eq!(files(home.path()).list(Config::Yours).await.unwrap(), []);
    }

    #[tokio::test]
    async fn a_job_record_gives_the_session_and_its_saved_flags_and_the_daemon_its_pid() {
        let home = tempfile::tempdir().unwrap();
        let jobs = home.path().join("remote/jobs/1e9fe7fb");
        fs::create_dir_all(&jobs).unwrap();
        fs::write(
            jobs.join("state.json"),
            r#"{"sessionId":"1e9fe7fb-37f3","name":"fix","respawnFlags":["--remote-control","--permission-mode","plan"],"state":"done"}"#,
        )
        .unwrap();
        fs::write(
            home.path().join("remote/daemon.status.json"),
            r#"{"supervisorPid":35037}"#,
        )
        .unwrap();
        let sessions = files(home.path());
        let job = sessions.job(Config::Remote, &"1e9fe7fb".into()).await.unwrap().unwrap();
        assert_eq!(job.session_id, "1e9fe7fb-37f3");
        assert_eq!(job.respawn_flags, ["--remote-control", "--permission-mode", "plan"]);
        assert_eq!(sessions.job(Config::Remote, &"00000000".into()).await.unwrap(), None);
        assert_eq!(sessions.job(Config::Remote, &"../x".into()).await.unwrap(), None);
        assert_eq!(sessions.background_process(Config::Remote).await.unwrap(), Some(35037));
        assert_eq!(sessions.background_process(Config::Yours).await.unwrap(), None);
    }
}
