//! The desktop app's `Cookies` database: whether chat is signed in, and removing claude.ai's cookies.

use std::path::Path;
use std::time::Duration;

use hotswap_engine::ports::PortError;
use rusqlite::{Connection, OpenFlags};

/// claude.ai and its subdomains.
const CLAUDE_AI: &str = "(host_key = 'claude.ai' OR host_key LIKE '%.claude.ai')";
/// The running app may hold the database for a moment.
const BUSY_WAIT: Duration = Duration::from_secs(2);

/// Whether the database holds a claude.ai `sessionKey`, which chat needs.
pub(super) fn has_session_key(path: &Path) -> Result<bool, PortError> {
    let db = open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.query_row(
        &format!("SELECT EXISTS (SELECT 1 FROM cookies WHERE name = 'sessionKey' AND {CLAUDE_AI})"),
        [],
        |row| row.get(0),
    )
    .map_err(sql_error("read the desktop app's cookies"))
}

/// Removes every claude.ai cookie, leaving the others.
pub(super) fn remove_claude_ai(path: &Path) -> Result<(), PortError> {
    let db = open(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.execute(&format!("DELETE FROM cookies WHERE {CLAUDE_AI}"), [])
        .map(drop)
        .map_err(sql_error("remove the desktop app's claude.ai cookies"))
}

fn open(path: &Path, flags: OpenFlags) -> Result<Connection, PortError> {
    let db = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(sql_error("open the desktop app's cookies"))?;
    db.busy_timeout(BUSY_WAIT)
        .map_err(sql_error("open the desktop app's cookies"))?;
    Ok(db)
}

fn sql_error(what: &str) -> impl FnOnce(rusqlite::Error) -> PortError + '_ {
    move |error| PortError::new(format!("couldn't {what}: {error}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A cookies database with Chromium's table and the given cookies.
    pub(crate) fn cookies_db(path: &Path, cookies: &[(&str, &str)]) {
        let db = Connection::open(path).unwrap();
        db.execute_batch("CREATE TABLE cookies (host_key TEXT NOT NULL, name TEXT NOT NULL, value TEXT)")
            .unwrap();
        for (host, name) in cookies {
            db.execute("INSERT INTO cookies VALUES (?1, ?2, 'v')", [host, name])
                .unwrap();
        }
    }

    fn names(path: &Path) -> Vec<String> {
        let db = Connection::open(path).unwrap();
        let mut query = db
            .prepare("SELECT host_key || ' ' || name FROM cookies ORDER BY 1")
            .unwrap();
        query
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn a_claude_ai_session_key_means_chat_is_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cookies");
        cookies_db(&path, &[(".claude.ai", "sessionKey"), (".example.com", "id")]);
        assert!(has_session_key(&path).unwrap());
    }

    #[test]
    fn a_session_key_for_another_site_does_not_count() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cookies");
        cookies_db(&path, &[("notclaude.ai", "sessionKey"), ("claude.ai", "other")]);
        assert!(!has_session_key(&path).unwrap());
    }

    #[test]
    fn removing_claude_ai_cookies_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cookies");
        cookies_db(
            &path,
            &[
                (".claude.ai", "sessionKey"),
                ("claude.ai", "lastActiveOrg"),
                ("a.claude.ai", "x"),
                ("notclaude.ai", "y"),
                (".example.com", "id"),
            ],
        );
        remove_claude_ai(&path).unwrap();
        assert_eq!(names(&path), [".example.com id", "notclaude.ai y"]);
        assert!(!has_session_key(&path).unwrap());
    }

    #[test]
    fn a_file_that_is_not_a_cookies_database_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Cookies");
        std::fs::write(&path, b"not sqlite at all, just some text that is long enough").unwrap();
        assert!(has_session_key(&path).is_err());
    }
}
