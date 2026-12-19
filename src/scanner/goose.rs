//! Goose (`goose`): one SQLite store, `<data>/sessions/sessions.db`.
//!
//! Schema v18: `sessions(id, name, description, session_type, working_dir,
//! created_at, updated_at, archived_at, parent_session_id, ...)` and
//! `messages(session_id, role, content_json, created_timestamp,
//! metadata_json, ...)`. Columns added by later migrations are optional.
//! Legacy pre-1.10 `<id>.jsonl` files in the same folder are imported by
//! Goose itself and deliberately ignored here.

use std::io;
use std::path::Path;

use rusqlite::Connection;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::project_name_from_path;
use super::store_util::{
    SQL_TEXT_CHARS, column_or, open_read_only, parse_time_ms, push_preview, push_prompt_previews,
    table_columns,
};

const MAX_PROMPTS: i64 = 3;
/// Names Goose assigns before a session is titled.
const PLACEHOLDER_NAMES: &[&str] = &["CLI Session", "New Chat", "ACP Session", "New session"];

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_db(&crate::config::goose_sessions_db()?)
}

pub(crate) fn scan_db(path: &Path) -> Result<Vec<Session>, AgfError> {
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    scan_connection(&open_read_only(path)?)
}

fn scan_connection(connection: &Connection) -> Result<Vec<Session>, AgfError> {
    let columns = table_columns(connection, "sessions")?;
    if !columns.contains("id") || !columns.contains("working_dir") {
        return Err(
            io::Error::other("Goose sessions.db has no recognizable sessions table").into(),
        );
    }
    let message_columns = table_columns(connection, "messages")?;
    let has_messages = ["session_id", "role", "content_json", "created_timestamp"]
        .iter()
        .all(|column| message_columns.contains(*column));
    // Goose hides rows whose metadata marks them invisible to the user.
    let visible = if message_columns.contains("metadata_json") {
        "COALESCE(CASE WHEN json_valid(m.metadata_json) \
         THEN json_extract(m.metadata_json, '$.userVisible') END, 1) != 0"
    } else {
        "1"
    };
    let normalized = "CASE WHEN m.created_timestamp > 10000000000 \
                      THEN m.created_timestamp ELSE m.created_timestamp * 1000 END";
    let (last_message, prompts) = if has_messages {
        (
            // Goose's own sort key; old rows stored milliseconds.
            format!("(SELECT MAX({normalized}) FROM messages m WHERE m.session_id = s.id)"),
            format!(
                "(SELECT json_group_array(t) FROM ( \
                    SELECT substr(json_extract(j.value, '$.text'), 1, {SQL_TEXT_CHARS}) AS t \
                    FROM (SELECT m.content_json FROM messages m \
                          WHERE m.session_id = s.id AND m.role = 'user' AND {visible} \
                            AND json_valid(m.content_json) \
                          ORDER BY {normalized}, m.rowid LIMIT {MAX_PROMPTS}) um, \
                         json_each(um.content_json) j \
                    WHERE j.type = 'object' AND json_extract(j.value, '$.type') = 'text' \
                 ))"
            ),
        )
    } else {
        ("NULL".to_string(), "NULL".to_string())
    };
    let query = format!(
        "SELECT CAST(s.id AS TEXT), CAST(s.working_dir AS TEXT), \
                substr({name}, 1, {SQL_TEXT_CHARS}), substr({description}, 1, {SQL_TEXT_CHARS}), \
                CAST({session_type} AS TEXT), CAST({parent} AS TEXT), \
                ({archived}) IS NOT NULL, CAST({updated} AS TEXT), CAST({created} AS TEXT), \
                {last_message}, {prompts} \
         FROM sessions s",
        name = column_or(&columns, "name", "NULL"),
        description = column_or(&columns, "description", "NULL"),
        session_type = column_or(&columns, "session_type", "'user'"),
        parent = column_or(&columns, "parent_session_id", "NULL"),
        archived = column_or(&columns, "archived_at", "NULL"),
        updated = column_or(&columns, "updated_at", "NULL"),
        created = column_or(&columns, "created_at", "NULL"),
    );
    let mut statement = connection.prepare(&query)?;
    let rows = statement.query_map([], |row| {
        Ok(GooseRow {
            id: row.get(0)?,
            working_dir: row.get(1)?,
            name: row.get(2)?,
            description: row.get(3)?,
            session_type: row.get(4)?,
            parent: row.get(5)?,
            archived: row.get(6)?,
            updated: row.get(7)?,
            created: row.get(8)?,
            last_message: row.get(9)?,
            prompts: row.get(10)?,
        })
    })?;
    let mut sessions = Vec::new();
    for row in rows {
        if let Some(session) = row?.into_session() {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

struct GooseRow {
    id: Option<String>,
    working_dir: Option<String>,
    name: Option<String>,
    description: Option<String>,
    session_type: Option<String>,
    parent: Option<String>,
    archived: bool,
    updated: Option<String>,
    created: Option<String>,
    last_message: Option<i64>,
    prompts: Option<String>,
}

impl GooseRow {
    fn into_session(self) -> Option<Session> {
        let id = self.id.filter(|id| !id.is_empty())?;
        let working_dir = self.working_dir.unwrap_or_default();
        let session_type = self.session_type.unwrap_or_else(|| "user".to_string());
        // `scheduled` runs, subagents and hidden/ACP/gateway sessions stay
        // discoverable but are not top-level interactive sessions.
        let interactive = session_type == "user"
            && self.parent.as_deref().is_none_or(str::is_empty)
            && !self.archived;
        let timestamp = self
            .last_message
            .or_else(|| self.updated.as_deref().and_then(parse_time_ms))
            .or_else(|| self.created.as_deref().and_then(parse_time_ms))
            .unwrap_or(0);
        let mut summaries = Vec::new();
        let title = self
            .name
            .filter(|name| !name.trim().is_empty())
            .or(self.description);
        if let Some(title) = title.filter(|title| !PLACEHOLDER_NAMES.contains(&title.trim())) {
            push_preview(&mut summaries, Some(&title));
        }
        if let Some(blob) = self.prompts {
            // Malformed aggregation output only costs the previews.
            let prompts = serde_json::from_str::<Vec<Option<String>>>(&blob).unwrap_or_default();
            push_prompt_previews(&mut summaries, prompts.iter().map(Option::as_deref));
        }
        Some(Session {
            agent: Agent::Goose,
            session_id: id,
            project_name: project_name_from_path(&working_dir),
            project_path: working_dir,
            summaries,
            timestamp,
            git_branch: None,
            worktree: None,
            recap: None,
            interactive,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    const V18_SCHEMA: &str = "
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '',
            user_set_name BOOLEAN DEFAULT FALSE, session_type TEXT NOT NULL DEFAULT 'user',
            working_dir TEXT NOT NULL, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
            updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, extension_data TEXT DEFAULT '{}',
            schedule_id TEXT, recipe_json TEXT, provider_name TEXT,
            goose_mode TEXT NOT NULL DEFAULT 'auto', archived_at TIMESTAMP, project_id TEXT,
            parent_session_id TEXT
        );
        CREATE TABLE messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT,
            session_id TEXT NOT NULL REFERENCES sessions(id), role TEXT NOT NULL,
            content_json TEXT NOT NULL, created_timestamp INTEGER NOT NULL,
            timestamp TIMESTAMP DEFAULT CURRENT_TIMESTAMP, tokens INTEGER, metadata_json TEXT
        );";

    fn session(id: &str, sessions: &[Session]) -> Session {
        sessions
            .iter()
            .find(|session| session.session_id == id)
            .unwrap_or_else(|| panic!("missing {id}"))
            .clone()
    }

    fn text(content: &str) -> String {
        serde_json::json!([{"type": "text", "text": content}]).to_string()
    }

    #[test]
    fn v18_rows_classify_types_and_use_last_message_time() {
        let dir = TempDir::new("goose-v18");
        let path = dir.path().join("sessions.db");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        writer.execute_batch(V18_SCHEMA).unwrap();
        writer
            .execute_batch(
                "INSERT INTO sessions (id, name, session_type, working_dir, created_at, updated_at)
                 VALUES ('20261218_1', 'Fix parser', 'user', '/work/parser', '2026-12-18 09:00:00', '2026-12-18 09:12:44'),
                        ('20261218_2', 'CLI Session', 'scheduled', '/work/cron', '2026-12-18 08:00:00', '2026-12-18T08:30:00+00:00'),
                        ('20261218_3', '', 'sub_agent', '/work/parser', '2026-12-18 08:00:00', '2026-12-18 08:00:00'),
                        ('20261218_4', 'New Chat', 'acp', '/work/acp', '2026-12-18 08:00:00', '2026-12-18 08:00:00'),
                        ('20261218_5', 'Archived', 'user', '/work/old', '2026-12-18 08:00:00', '2026-12-18 08:00:00');
                 UPDATE sessions SET parent_session_id = '20261218_1' WHERE id = '20261218_3';
                 UPDATE sessions SET archived_at = '2026-12-18 10:00:00' WHERE id = '20261218_5';",
            )
            .unwrap();
        let insert = |session: &str, role: &str, content: String, ts: i64, meta: Option<&str>| {
            writer
                .execute(
                    "INSERT INTO messages (session_id, role, content_json, created_timestamp, metadata_json)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    rusqlite::params![session, role, content, ts, meta],
                )
                .unwrap();
        };
        insert(
            "20261218_1",
            "user",
            text("hidden system nudge"),
            1_797_584_000,
            Some(r#"{"userVisible":false}"#),
        );
        insert(
            "20261218_1",
            "user",
            text("  first\n prompt "),
            1_797_584_100,
            Some(r#"{"userVisible":true}"#),
        );
        insert(
            "20261218_1",
            "assistant",
            text("answer"),
            1_797_584_200,
            None,
        );
        // Older rows stored milliseconds; Goose treats > 1e10 as ms.
        insert(
            "20261218_1",
            "user",
            text("second prompt"),
            1_797_585_164_500,
            Some("not json"),
        );
        insert(
            "20261218_1",
            "user",
            serde_json::json!([{"type": "image", "data": "x"}, {"type": "text", "text": "third"}])
                .to_string(),
            1_797_585_000,
            None,
        );
        insert(
            "20261218_2",
            "user",
            "{not json".into(),
            1_797_583_000,
            None,
        );
        // Slash commands and injected context are not prompt previews; a
        // command only labels a session that has nothing else.
        insert("20261218_4", "user", text("/compact"), 1_797_580_001, None);
        insert(
            "20261218_4",
            "user",
            text("<environment_context>cwd</environment_context>"),
            1_797_580_002,
            None,
        );
        insert("20261218_5", "user", text("/clear"), 1_797_580_001, None);
        insert("20261218_5", "user", text("real ask"), 1_797_580_002, None);

        let sessions = scan_db(&path).unwrap();
        assert_eq!(sessions.len(), 5);
        let main = session("20261218_1", &sessions);
        assert!(main.interactive);
        assert_eq!(main.project_path, "/work/parser");
        assert_eq!(main.project_name, "parser");
        assert_eq!(main.timestamp, 1_797_585_164_500);
        assert_eq!(
            main.summaries,
            ["Fix parser", "first prompt", "third", "second prompt"]
        );
        let scheduled = session("20261218_2", &sessions);
        assert!(!scheduled.interactive);
        assert!(
            scheduled.summaries.is_empty(),
            "placeholder name and malformed JSON skipped"
        );
        assert_eq!(scheduled.timestamp, 1_797_583_000_000);
        let subagent = session("20261218_3", &sessions);
        assert!(!subagent.interactive);
        assert_eq!(
            subagent.timestamp, 1_797_580_800_000,
            "falls back to updated_at text"
        );
        assert!(!session("20261218_4", &sessions).interactive);
        assert_eq!(session("20261218_4", &sessions).summaries, ["/compact"]);
        assert!(!session("20261218_5", &sessions).interactive);
        assert_eq!(
            session("20261218_5", &sessions).summaries,
            ["Archived", "real ask"]
        );
        // Writes are still possible for the provider while AGF holds nothing.
        writer
            .execute(
                "UPDATE sessions SET name = 'renamed' WHERE id = '20261218_1'",
                [],
            )
            .unwrap();
    }

    #[test]
    fn older_schema_without_optional_columns_degrades_to_fewer_fields() {
        let dir = TempDir::new("goose-old");
        let path = dir.path().join("sessions.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, description TEXT, working_dir TEXT,
                                        created_at TIMESTAMP, updated_at TIMESTAMP);
                 CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT,
                                        content_json TEXT, created_timestamp INTEGER);
                 INSERT INTO sessions VALUES ('20250101_1', 'legacy description', '/work/legacy',
                                              '2025-01-01T00:00:00Z', '2025-01-02T00:00:00Z');",
            )
            .unwrap();
        let sessions = scan_db(&path).unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].interactive);
        assert_eq!(sessions[0].summaries, ["legacy description"]);
        assert_eq!(sessions[0].timestamp, 1_735_776_000_000);

        writer.execute_batch("DROP TABLE messages;").unwrap();
        assert_eq!(scan_db(&path).unwrap().len(), 1);
    }

    #[test]
    fn missing_store_is_empty_and_unreadable_store_is_an_error() {
        let dir = TempDir::new("goose-errors");
        assert!(scan_db(&dir.path().join("sessions.db")).unwrap().is_empty());
        let path = dir.path().join("broken.db");
        std::fs::write(&path, b"this is not a sqlite database at all, just text").unwrap();
        assert!(scan_db(&path).is_err());
        let empty = dir.path().join("empty.db");
        Connection::open(&empty)
            .unwrap()
            .execute_batch("CREATE TABLE other (x INTEGER);")
            .unwrap();
        assert!(scan_db(&empty).is_err());
    }

    #[test]
    fn legacy_jsonl_files_beside_the_database_are_ignored() {
        let dir = TempDir::new("goose-legacy");
        std::fs::write(
            dir.path().join("20240101_1.jsonl"),
            b"{\"working_dir\":\"/x\"}\n",
        )
        .unwrap();
        let path = dir.path().join("sessions.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(V18_SCHEMA)
            .unwrap();
        assert!(scan_db(&path).unwrap().is_empty());
    }
}
