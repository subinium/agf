//! Crush (`crush`, Charm): one SQLite database per project,
//! `<data_dir>/crush.db` (usually `<project>/.crush`), found through the
//! global `projects.json` index `{"projects":[{"path","data_dir",
//! "last_accessed"}]}`. Projects last opened before Crush v0.25.0 are not
//! indexed and therefore not listed.
//!
//! `sessions(id, parent_session_id, title, message_count, updated_at,
//! created_at, ...)` and `messages(session_id, role, parts, created_at, ...)`;
//! times are Unix seconds. `parts` is `[{"type":"text","data":{"text"}}]`.
//! Sessions record no cwd, so the project `path` stands in for it. A
//! session created with `crush -D <dir>` resumes only with the same `-D`,
//! which AGF cannot pass; Crush then reports the id as unknown.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::store_util::{
    SQL_TEXT_CHARS, column_or, epoch_to_ms, open_read_only, push_preview, push_prompt_previews,
    read_json_bounded, table_columns,
};
use super::{ScanOutcome, debug_skipped, project_name_from_path};

const MAX_INDEX_BYTES: u64 = 8 * 1024 * 1024;
const MAX_PROMPTS: i64 = 3;
const PLACEHOLDER_TITLES: &[&str] = &["Untitled Session", "New Session"];

pub fn scan() -> Result<ScanOutcome, AgfError> {
    scan_index(&crate::config::crush_projects_file()?)
}

/// One `(data_dir, project path)` per database. Several paths can share a
/// data dir (Crush walks up to the closest `.crush`); prefer the path that
/// owns it, then the most recently registered one (the list is MRU-first).
pub(crate) fn projects(index: &Path) -> Result<Option<Vec<(PathBuf, String)>>, AgfError> {
    if !index.try_exists()? {
        return Ok(None);
    }
    let value = read_json_bounded(index, MAX_INDEX_BYTES)?.ok_or_else(|| {
        io::Error::other(format!(
            "unreadable Crush project index {}",
            index.display()
        ))
    })?;
    let mut by_dir: HashMap<PathBuf, String> = HashMap::new();
    let mut order = Vec::new();
    for project in value
        .get("projects")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(path) = project
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.is_empty())
        else {
            continue;
        };
        let data_dir = project
            .get("data_dir")
            .and_then(Value::as_str)
            .filter(|dir| !dir.is_empty())
            .map(|dir| Path::new(path).join(dir))
            .unwrap_or_else(|| Path::new(path).join(".crush"));
        let owns = data_dir.parent() == Some(Path::new(path));
        match by_dir.get_mut(&data_dir) {
            Some(existing) => {
                if owns && data_dir.parent() != Some(Path::new(existing.as_str())) {
                    *existing = path.to_string();
                }
            }
            None => {
                order.push(data_dir.clone());
                by_dir.insert(data_dir, path.to_string());
            }
        }
    }
    Ok(Some(
        order
            .into_iter()
            .map(|dir| {
                let path = by_dir.remove(&dir).expect("indexed data dir");
                (dir, path)
            })
            .collect(),
    ))
}

/// Each project database is read on its own. `projects.json` lists every
/// project ever opened, so one corrupt, locked or unreadable `crush.db` must
/// not hide the others: it is skipped and the outcome marked incomplete
/// (shown, never cached). The scan fails only when no database was readable.
pub(crate) fn scan_index(index: &Path) -> Result<ScanOutcome, AgfError> {
    let Some(projects) = projects(index)? else {
        return Ok(ScanOutcome::complete(Vec::new()));
    };
    let mut sessions = Vec::new();
    let mut read_any = false;
    let mut first_error = None;
    for (data_dir, path) in projects {
        let db = data_dir.join("crush.db");
        let result = match db.try_exists() {
            Ok(false) => continue,
            Ok(true) => scan_db(&db, &path),
            Err(error) => Err(error.into()),
        };
        match result {
            Ok(found) => {
                read_any = true;
                sessions.extend(found);
            }
            Err(error) => {
                debug_skipped(Agent::Crush, &db, &error);
                first_error.get_or_insert(error);
            }
        }
    }
    match first_error {
        Some(error) if !read_any => Err(error),
        first_error => Ok(ScanOutcome {
            sessions,
            complete: first_error.is_none(),
        }),
    }
}

pub(crate) fn scan_db(db: &Path, project_path: &str) -> Result<Vec<Session>, AgfError> {
    scan_connection(&open_read_only(db)?, project_path)
}

fn scan_connection(connection: &Connection, project_path: &str) -> Result<Vec<Session>, AgfError> {
    let columns = table_columns(connection, "sessions")?;
    if !columns.contains("id") {
        return Err(io::Error::other("Crush database has no recognizable sessions table").into());
    }
    let message_columns = table_columns(connection, "messages")?;
    let has_messages = ["session_id", "role", "parts"]
        .iter()
        .all(|column| message_columns.contains(*column));
    let order = column_or(&message_columns, "created_at", "m.rowid");
    let prompts = if has_messages {
        format!(
            "(SELECT json_group_array(t) FROM ( \
                SELECT substr(json_extract(j.value, '$.data.text'), 1, {SQL_TEXT_CHARS}) AS t \
                FROM (SELECT m.parts FROM messages m \
                      WHERE m.session_id = s.id AND m.role = 'user' AND json_valid(m.parts) \
                      ORDER BY {order}, m.rowid LIMIT {MAX_PROMPTS}) um, \
                     json_each(um.parts) j \
                WHERE j.type = 'object' AND json_extract(j.value, '$.type') = 'text' \
                  AND COALESCE(json_extract(j.value, '$.data.hidden'), 0) = 0 \
             ))"
        )
    } else {
        "NULL".to_string()
    };
    let query = format!(
        "SELECT CAST(s.id AS TEXT), substr({title}, 1, {SQL_TEXT_CHARS}), \
                CAST({parent} AS TEXT), {updated}, {created}, {prompts} \
         FROM sessions s",
        title = column_or(&columns, "title", "NULL"),
        parent = column_or(&columns, "parent_session_id", "NULL"),
        updated = column_or(&columns, "updated_at", "NULL"),
        created = column_or(&columns, "created_at", "NULL"),
    );
    let mut statement = connection.prepare(&query)?;
    let mut rows = statement.query([])?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next()? {
        let Some(id) = row.get::<_, Option<String>>(0)?.filter(|id| !id.is_empty()) else {
            continue;
        };
        let title: Option<String> = row.get(1)?;
        let parent: Option<String> = row.get(2)?;
        let number = |index: usize| row.get::<_, Option<i64>>(index).unwrap_or(None);
        let timestamp = number(3).or(number(4)).map(epoch_to_ms).unwrap_or(0);
        let mut summaries = Vec::new();
        if let Some(title) = title.filter(|title| !PLACEHOLDER_TITLES.contains(&title.trim())) {
            push_preview(&mut summaries, Some(&title));
        }
        if let Some(blob) = row.get::<_, Option<String>>(5)? {
            let prompts = serde_json::from_str::<Vec<Option<String>>>(&blob).unwrap_or_default();
            push_prompt_previews(&mut summaries, prompts.iter().map(Option::as_deref));
        }
        sessions.push(Session {
            agent: Agent::Crush,
            session_id: id,
            project_name: project_name_from_path(project_path),
            project_path: project_path.to_string(),
            summaries,
            timestamp,
            git_branch: None,
            worktree: None,
            recap: None,
            // Sub-agent sessions; `crush run` sessions carry no marker.
            interactive: parent.is_none_or(|parent| parent.is_empty()),
        });
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    const SCHEMA: &str = "
        CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL,
            message_count INTEGER NOT NULL DEFAULT 0, prompt_tokens INTEGER NOT NULL DEFAULT 0,
            completion_tokens INTEGER NOT NULL DEFAULT 0, cost REAL NOT NULL DEFAULT 0.0,
            updated_at INTEGER NOT NULL, created_at INTEGER NOT NULL, summary_message_id TEXT,
            todos TEXT, channel TEXT);
        CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL,
            parts TEXT NOT NULL default '[]', model TEXT, created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL, finished_at INTEGER);";

    fn parts(text: &str, hidden: bool) -> String {
        serde_json::json!([{"type": "text", "data": {"text": text, "hidden": hidden}},
                           {"type": "finish", "data": {"reason": "stop"}}])
        .to_string()
    }

    fn seed(db: &Path) -> Connection {
        let connection = Connection::open(db).unwrap();
        connection
            .execute_batch("PRAGMA journal_mode=WAL;")
            .unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch(
                "INSERT INTO sessions (id, parent_session_id, title, updated_at, created_at) VALUES
                    ('s-main', NULL, 'Wire up config', 1797585164, 1797580000),
                    ('s-new', NULL, 'Untitled Session', 1797580800, 1797580800),
                    ('s-task', 's-main', 'Find callers', 1797585000, 1797585000);",
            )
            .unwrap();
        for (id, session, text, hidden, at) in [
            ("m1", "s-main", "continue generated", true, 1797580001),
            ("m2", "s-main", "wire the config loader", false, 1797580002),
            // Slash commands are not prompt previews.
            ("m4", "s-main", "/compact", false, 1797580004),
            ("m3", "s-new", "{broken", false, 1797580003),
        ] {
            let body = if text.starts_with('{') {
                text.to_string()
            } else {
                parts(text, hidden)
            };
            connection
                .execute(
                    "INSERT INTO messages (id, session_id, role, parts, created_at, updated_at)
                     VALUES (?1, ?2, 'user', ?3, ?4, ?4)",
                    rusqlite::params![id, session, body, at],
                )
                .unwrap();
        }
        connection
    }

    #[test]
    fn index_dedupes_shared_data_dirs_and_lists_each_project_once() {
        let root = TempDir::new("crush");
        let project = root.path().join("proj");
        let nested = project.join("sub/dir");
        let other = root.path().join("other");
        std::fs::create_dir_all(project.join(".crush")).unwrap();
        std::fs::create_dir_all(other.join("custom-data")).unwrap();
        let _writer = seed(&project.join(".crush/crush.db"));
        drop(seed(&other.join("custom-data/crush.db")));
        let index = root.path().join("projects.json");
        std::fs::write(
            &index,
            serde_json::json!({"projects": [
                {"path": nested, "data_dir": project.join(".crush"), "last_accessed": "2026-12-18T09:00:00Z"},
                {"path": project, "data_dir": project.join(".crush"), "last_accessed": "2026-12-17T09:00:00Z"},
                {"path": other, "data_dir": other.join("custom-data"), "last_accessed": "2026-12-16T09:00:00Z"},
                {"path": root.path().join("never-opened"), "data_dir": root.path().join("never-opened/.crush")},
                {"data_dir": "/no/path"}
            ]})
            .to_string(),
        )
        .unwrap();
        let listed = projects(&index).unwrap().unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(
            listed[0],
            (
                project.join(".crush"),
                project.to_string_lossy().into_owned()
            )
        );
        let outcome = scan_index(&index).unwrap();
        assert!(outcome.complete);
        let sessions = outcome.sessions;
        assert_eq!(sessions.len(), 6);
        let main = sessions
            .iter()
            .find(|s| s.session_id == "s-main" && s.project_path == project.to_string_lossy())
            .unwrap();
        assert!(main.interactive);
        assert_eq!(main.timestamp, 1_797_585_164_000);
        assert_eq!(main.summaries, ["Wire up config", "wire the config loader"]);
        let fresh = sessions.iter().find(|s| s.session_id == "s-new").unwrap();
        assert!(
            fresh.summaries.is_empty(),
            "placeholder title and broken parts skipped"
        );
        assert!(
            !sessions
                .iter()
                .find(|s| s.session_id == "s-task")
                .unwrap()
                .interactive
        );
        assert!(
            sessions
                .iter()
                .any(|s| s.project_path == other.to_string_lossy())
        );
    }

    #[test]
    fn missing_index_is_empty_and_broken_stores_are_errors() {
        let root = TempDir::new("crush-errors");
        let index = root.path().join("projects.json");
        assert!(scan_index(&index).unwrap().sessions.is_empty());
        std::fs::write(&index, b"{not json").unwrap();
        assert!(scan_index(&index).is_err());
        let project = root.path().join("p");
        std::fs::create_dir_all(project.join(".crush")).unwrap();
        std::fs::write(
            project.join(".crush/crush.db"),
            b"definitely not a sqlite file",
        )
        .unwrap();
        std::fs::write(
            &index,
            serde_json::json!({"projects": [{"path": project, "data_dir": project.join(".crush")}]})
                .to_string(),
        )
        .unwrap();
        assert!(scan_index(&index).is_err());
    }

    /// `projects.json` with a readable project and one whose `crush.db` is
    /// corrupt.
    fn index_with_one_corrupt_project(root: &Path) -> (PathBuf, PathBuf) {
        let good = root.join("good");
        let bad = root.join("bad");
        std::fs::create_dir_all(good.join(".crush")).unwrap();
        std::fs::create_dir_all(bad.join(".crush")).unwrap();
        drop(seed(&good.join(".crush/crush.db")));
        let corrupt = bad.join(".crush/crush.db");
        std::fs::write(&corrupt, b"definitely not a sqlite file").unwrap();
        let index = root.join("projects.json");
        std::fs::write(
            &index,
            serde_json::json!({"projects": [
                {"path": bad, "data_dir": bad.join(".crush")},
                {"path": good, "data_dir": good.join(".crush")}
            ]})
            .to_string(),
        )
        .unwrap();
        (index, corrupt)
    }

    #[test]
    fn one_unreadable_project_database_does_not_hide_the_others() {
        let root = TempDir::new("crush-partial");
        let (index, _) = index_with_one_corrupt_project(root.path());
        let outcome = scan_index(&index).unwrap();
        assert!(!outcome.complete, "a skipped database is not a full scan");
        let mut ids: Vec<_> = outcome
            .sessions
            .iter()
            .map(|s| s.session_id.as_str())
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, ["s-main", "s-new", "s-task"]);
        assert!(
            outcome
                .sessions
                .iter()
                .all(|s| s.project_path == root.path().join("good").to_string_lossy())
        );
    }

    /// End to end through `scan_agent_consistent`: the partial result is
    /// returned but carries no fingerprint, so it is never cached; once every
    /// database reads again the scan is cacheable.
    #[test]
    fn partial_scan_is_returned_but_never_cacheable() {
        const CHILD_ENV: &str = "AGF_CRUSH_PARTIAL_FIXTURE_ROOT";
        let Some(root) = std::env::var_os(CHILD_ENV) else {
            let root = TempDir::new("crush-partial-cache");
            index_with_one_corrupt_project(root.path());
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "scanner::crush::tests::partial_scan_is_returned_but_never_cacheable",
                    "--nocapture",
                ])
                .env("CRUSH_GLOBAL_DATA", root.path())
                .env(CHILD_ENV, root.path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        };
        let root = PathBuf::from(root);
        assert_eq!(
            crate::config::crush_projects_file().unwrap(),
            root.join("projects.json")
        );
        let partial = crate::scanner::scan_agent_consistent(Agent::Crush).unwrap();
        assert_eq!(partial.sessions.len(), 3);
        assert!(partial.fingerprint.is_none());
        std::fs::remove_file(root.join("bad/.crush/crush.db")).unwrap();
        let full = crate::scanner::scan_agent_consistent(Agent::Crush).unwrap();
        assert_eq!(full.sessions.len(), 3);
        assert!(full.fingerprint.is_some());
    }

    #[test]
    fn older_schema_without_messages_or_parent_column() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, title TEXT, updated_at INTEGER, created_at INTEGER);
                 INSERT INTO sessions VALUES ('old', 'Old one', NULL, 1797585164);",
            )
            .unwrap();
        let sessions = scan_connection(&connection, "/work/old").unwrap();
        assert_eq!(sessions[0].summaries, ["Old one"]);
        assert_eq!(sessions[0].timestamp, 1_797_585_164_000);
        assert!(sessions[0].interactive);
        assert_eq!(sessions[0].project_name, "old");
    }
}
