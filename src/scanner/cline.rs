//! Cline CLI (`cline`, 3.x): the session index `<db dir>/sessions.db`,
//! default `~/.cline/data/db/sessions.db`. The directory is shared with the
//! VS Code / JetBrains extensions and a hub daemon writes it concurrently,
//! so it is only ever opened read-only.
//!
//! `sessions(session_id, source, started_at, updated_at, interactive, cwd,
//! workspace_root, parent_session_id, is_subagent, prompt, metadata_json,
//! ...)`; columns added by later `ALTER TABLE`s are optional. Times are ISO
//! text. `metadata_json` carries `title`, `git.branch`, and `importedFrom`
//! on sessions Cline imported from Claude Code / Codex / OpenCode.

use std::io;
use std::path::Path;

use rusqlite::Connection;
use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::project_name_from_path;
use super::store_util::{
    SQL_TEXT_CHARS, column_or, open_read_only, parse_time_ms, push_preview, push_prompt_previews,
    table_columns,
};

/// Metadata is small (title, git, import marker); larger blobs are skipped.
const MAX_METADATA_CHARS: i64 = 64 * 1024;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_db(&crate::config::cline_db_dir()?.join("sessions.db"))
}

pub(crate) fn scan_db(path: &Path) -> Result<Vec<Session>, AgfError> {
    if !path.try_exists()? {
        return Ok(Vec::new());
    }
    scan_connection(&open_read_only(path)?)
}

/// Sources the `cline` CLI itself writes; IDE and kanban sessions live in
/// the same table but are not known to resume with `cline --id`.
fn is_cli_source(source: &str) -> bool {
    matches!(source, "cli" | "subagent") || source.starts_with("cline-cli")
}

fn scan_connection(connection: &Connection) -> Result<Vec<Session>, AgfError> {
    let columns = table_columns(connection, "sessions")?;
    if !columns.contains("session_id") || !columns.contains("cwd") {
        return Err(
            io::Error::other("Cline sessions.db has no recognizable sessions table").into(),
        );
    }
    let query = format!(
        "SELECT CAST(session_id AS TEXT), CAST({source} AS TEXT), CAST(cwd AS TEXT), \
                CAST({workspace} AS TEXT), CAST({started} AS TEXT), CAST({updated} AS TEXT), \
                {interactive}, {subagent}, CAST({parent} AS TEXT), \
                substr({prompt}, 1, {SQL_TEXT_CHARS}), \
                CASE WHEN length({metadata}) <= {MAX_METADATA_CHARS} THEN {metadata} END \
         FROM sessions",
        source = column_or(&columns, "source", "'cli'"),
        workspace = column_or(&columns, "workspace_root", "NULL"),
        started = column_or(&columns, "started_at", "NULL"),
        updated = column_or(&columns, "updated_at", "NULL"),
        interactive = column_or(&columns, "interactive", "1"),
        subagent = column_or(&columns, "is_subagent", "0"),
        parent = column_or(&columns, "parent_session_id", "NULL"),
        prompt = column_or(&columns, "prompt", "NULL"),
        metadata = column_or(&columns, "metadata_json", "NULL"),
    );
    let mut statement = connection.prepare(&query)?;
    let mut rows = statement.query([])?;
    let mut sessions = Vec::new();
    while let Some(row) = rows.next()? {
        let flag = |index: usize| -> rusqlite::Result<bool> {
            Ok(row
                .get::<_, Option<i64>>(index)
                .unwrap_or(None)
                .unwrap_or(0)
                != 0)
        };
        let Some(id) = row.get::<_, Option<String>>(0)?.filter(|id| !id.is_empty()) else {
            continue;
        };
        let source: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
        if !is_cli_source(&source) {
            continue;
        }
        let metadata: Option<Value> = row
            .get::<_, Option<String>>(10)?
            .and_then(|text| serde_json::from_str(&text).ok());
        // Cline copies of Claude Code / Codex / OpenCode sessions.
        if metadata
            .as_ref()
            .and_then(|meta| meta.get("importedFrom"))
            .is_some_and(Value::is_object)
        {
            continue;
        }
        let cwd = row
            .get::<_, Option<String>>(2)?
            .filter(|cwd| !cwd.is_empty())
            .or(row.get::<_, Option<String>>(3)?)
            .unwrap_or_default();
        let started: Option<String> = row.get(4)?;
        let updated: Option<String> = row.get(5)?;
        let timestamp = updated
            .as_deref()
            .and_then(parse_time_ms)
            .or_else(|| started.as_deref().and_then(parse_time_ms))
            .unwrap_or(0);
        let interactive = flag(6)?
            && !flag(7)?
            && row
                .get::<_, Option<String>>(8)?
                .is_none_or(|parent| parent.is_empty())
            && source != "subagent";
        let prompt: Option<String> = row.get(9)?;
        let mut summaries = Vec::new();
        let title = metadata
            .as_ref()
            .and_then(|meta| meta.get("title"))
            .and_then(Value::as_str);
        push_preview(&mut summaries, title);
        push_prompt_previews(&mut summaries, [prompt.as_deref()]);
        let git_branch = metadata
            .as_ref()
            .and_then(|meta| meta.pointer("/git/branch"))
            .and_then(Value::as_str)
            .filter(|branch| !branch.is_empty())
            .map(str::to_string);
        sessions.push(Session {
            agent: Agent::Cline,
            session_id: id,
            project_name: project_name_from_path(&cwd),
            project_path: cwd,
            summaries,
            timestamp,
            git_branch,
            worktree: None,
            recap: None,
            interactive,
        });
    }
    Ok(sessions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    const SCHEMA: &str = "CREATE TABLE sessions (
        session_id TEXT PRIMARY KEY, source TEXT NOT NULL, pid INTEGER NOT NULL,
        started_at TEXT NOT NULL, ended_at TEXT, exit_code INTEGER, status TEXT NOT NULL,
        status_lock INTEGER NOT NULL DEFAULT 0, interactive INTEGER NOT NULL,
        provider TEXT NOT NULL, model TEXT NOT NULL, cwd TEXT NOT NULL,
        workspace_root TEXT NOT NULL, team_name TEXT, enable_tools INTEGER NOT NULL,
        enable_spawn INTEGER NOT NULL, enable_teams INTEGER NOT NULL, parent_session_id TEXT,
        parent_agent_id TEXT, agent_id TEXT, conversation_id TEXT,
        is_subagent INTEGER NOT NULL DEFAULT 0, prompt TEXT, metadata_json TEXT,
        transcript_path TEXT NOT NULL DEFAULT '', hook_path TEXT NOT NULL, messages_path TEXT,
        updated_at TEXT NOT NULL)";

    fn insert(
        connection: &Connection,
        id: &str,
        source: &str,
        interactive: i64,
        is_subagent: i64,
        parent: Option<&str>,
        metadata: Option<&str>,
    ) {
        connection
            .execute(
                "INSERT INTO sessions (session_id, source, pid, started_at, status, interactive,
                    provider, model, cwd, workspace_root, enable_tools, enable_spawn, enable_teams,
                    parent_session_id, is_subagent, prompt, metadata_json, hook_path, updated_at)
                 VALUES (?1, ?2, 1, '2026-12-18T09:00:00.000Z', 'completed', ?3, 'cline', 'm',
                    '/work/cline', '/work', 1, 0, 0, ?4, ?5, ?6, ?7, '', '2026-12-18T09:12:44.000Z')",
                rusqlite::params![
                    id,
                    source,
                    interactive,
                    parent,
                    is_subagent,
                    format!("prompt for {id}"),
                    metadata
                ],
            )
            .unwrap();
    }

    #[test]
    fn command_and_injected_context_prompts_are_not_previews() {
        let dir = TempDir::new("cline-noise");
        let path = dir.path().join("sessions.db");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch(SCHEMA).unwrap();
        insert(&writer, "1797585164000_cmd01", "cli", 1, 0, None, None);
        insert(
            &writer,
            "1797585164001_ttl01",
            "cli",
            1,
            0,
            None,
            Some(r#"{"title":"Titled"}"#),
        );
        insert(&writer, "1797585164002_ctx01", "cli", 1, 0, None, None);
        for (id, prompt) in [
            ("1797585164000_cmd01", "/clear"),
            ("1797585164001_ttl01", "/compact"),
            (
                "1797585164002_ctx01",
                "<environment_context>cwd</environment_context>\n  real   ask",
            ),
        ] {
            writer
                .execute(
                    "UPDATE sessions SET prompt = ?2 WHERE session_id = ?1",
                    [id, prompt],
                )
                .unwrap();
        }
        let sessions = scan_db(&path).unwrap();
        let summaries = |id: &str| {
            sessions
                .iter()
                .find(|s| s.session_id == id)
                .unwrap()
                .summaries
                .clone()
        };
        // A lone command still labels the row; a title outranks it.
        assert_eq!(summaries("1797585164000_cmd01"), ["/clear"]);
        assert_eq!(summaries("1797585164001_ttl01"), ["Titled"]);
        assert_eq!(summaries("1797585164002_ctx01"), ["real ask"]);
    }

    #[test]
    fn cli_rows_classify_subagents_and_skip_imports_and_ide_sessions() {
        let dir = TempDir::new("cline");
        let path = dir.path().join("sessions.db");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL;").unwrap();
        writer.execute_batch(SCHEMA).unwrap();
        insert(
            &writer,
            "1797585164000_abc12",
            "cli",
            1,
            0,
            None,
            Some(r#"{"title":"Refactor  loader","git":{"branch":"main"}}"#),
        );
        insert(
            &writer,
            "1797585164001_run01",
            "cli",
            0,
            0,
            None,
            Some("not json"),
        );
        insert(
            &writer,
            "1797585164002_sub01",
            "subagent",
            1,
            1,
            Some("1797585164000_abc12"),
            None,
        );
        insert(
            &writer,
            "1797585164003_zen01",
            "cline-cli-zen",
            1,
            0,
            None,
            None,
        );
        insert(&writer, "1797585164004_vsc01", "vscode", 1, 0, None, None);
        insert(
            &writer,
            "1797585164005_imp01",
            "cli",
            1,
            0,
            None,
            Some(r#"{"importedFrom":{"tool":"claude-code","sourceSessionId":"u"}}"#),
        );
        let sessions = scan_db(&path).unwrap();
        let find = |id: &str| sessions.iter().find(|s| s.session_id == id);
        assert_eq!(sessions.len(), 4);
        let main = find("1797585164000_abc12").unwrap();
        assert!(main.interactive);
        assert_eq!(
            main.summaries,
            ["Refactor loader", "prompt for 1797585164000_abc12"]
        );
        assert_eq!(main.git_branch.as_deref(), Some("main"));
        assert_eq!(main.project_path, "/work/cline");
        assert_eq!(main.timestamp, 1_797_585_164_000);
        assert!(!find("1797585164001_run01").unwrap().interactive);
        assert!(!find("1797585164002_sub01").unwrap().interactive);
        assert!(find("1797585164003_zen01").unwrap().interactive);
        assert!(find("1797585164004_vsc01").is_none());
        assert!(find("1797585164005_imp01").is_none());
    }

    #[test]
    fn older_schema_without_later_columns_degrades() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE sessions (session_id TEXT PRIMARY KEY, source TEXT NOT NULL,
                    started_at TEXT NOT NULL, interactive INTEGER NOT NULL, cwd TEXT NOT NULL,
                    prompt TEXT, updated_at TEXT NOT NULL);
                 INSERT INTO sessions VALUES ('1_old00', 'cli', '2026-12-18T09:00:00Z', 1,
                    '/work/old', 'old prompt', 'garbage time');",
            )
            .unwrap();
        let sessions = scan_connection(&connection).unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].interactive);
        assert_eq!(sessions[0].summaries, ["old prompt"]);
        assert_eq!(
            sessions[0].timestamp, 1_797_584_400_000,
            "started_at fallback"
        );
        let other = Connection::open_in_memory().unwrap();
        other
            .execute_batch("CREATE TABLE tasks (id TEXT);")
            .unwrap();
        assert!(scan_connection(&other).is_err());
    }
}
