//! GitHub Copilot CLI (`copilot`): `$COPILOT_HOME` (default `~/.copilot`).
//!
//! * `session-state/<id>/events.jsonl` — the transcript; envelope
//!   `{type, id, parentId, timestamp, data}`. `session.start` /
//!   `session.resume` carry `data.context.{cwd, branch}`,
//!   `session.context_changed` carries `data.cwd`, `user.message` carries
//!   `data.content`.
//! * `session-state/<id>/workspace.yaml` — flat metadata (name, cwd, branch).
//! * `session-store.db` — optional SQLite index
//!   `sessions(id, cwd, repository, host_type, branch, summary, created_at,
//!   updated_at)`. It can lag (`/chronicle reindex` rebuilds it), so folders
//!   it does not list are still read from their own files.
//!
//! Only folders that exist are offered: resuming an unknown id silently
//! starts a new session. Legacy flat `session-state/<id>.jsonl` files and
//! `history-session-state/` are not resumable by current Copilot.

use std::collections::HashMap;
use std::io;
use std::path::Path;

use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::store_util::{
    SQL_TEXT_CHARS, column_or, file_mtime_ms, open_read_only, parse_time_ms, push_preview,
    push_prompt_previews, table_columns,
};
use super::{ScanOutcome, debug_skipped, project_name_from_path, read_head_tail};

const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;
const MAX_WORKSPACE_BYTES: u64 = 64 * 1024;
const MAX_PROMPTS: usize = 3;

pub fn scan() -> Result<ScanOutcome, AgfError> {
    scan_from(&crate::config::copilot_dir()?)
}

#[derive(Default)]
struct IndexRow {
    cwd: Option<String>,
    branch: Option<String>,
    summary: Option<String>,
    updated: Option<i64>,
}

pub(crate) fn scan_from(home: &Path) -> Result<ScanOutcome, AgfError> {
    let state = home.join("session-state");
    if !state.try_exists()? {
        return Ok(ScanOutcome::complete(Vec::new()));
    }
    // The index is optional: every session it lists also has a folder, read
    // below. A corrupt or locked index only costs its titles and cwds, so the
    // folders are still listed, but that result is not cached as complete.
    let index_path = home.join("session-store.db");
    let (index, complete) = match read_index(&index_path) {
        Ok(index) => (index, true),
        Err(error) => {
            debug_skipped(Agent::Copilot, &index_path, &error);
            (HashMap::new(), false)
        }
    };
    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(&state)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(id) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if let Some(session) = read_session(&entry.path(), id, &index)? {
            sessions.push(session);
        }
    }
    Ok(ScanOutcome { sessions, complete })
}

fn read_index(path: &Path) -> Result<HashMap<String, IndexRow>, AgfError> {
    let mut rows = HashMap::new();
    if !path.try_exists()? {
        return Ok(rows);
    }
    let connection = open_read_only(path)?;
    let columns = table_columns(&connection, "sessions")?;
    if !columns.contains("id") {
        // An index Copilot has not created yet; the folders still work.
        return Ok(rows);
    }
    let query = format!(
        "SELECT CAST(id AS TEXT), CAST({cwd} AS TEXT), CAST({branch} AS TEXT), \
                substr({summary}, 1, {SQL_TEXT_CHARS}), CAST({updated} AS TEXT), \
                CAST({created} AS TEXT) FROM sessions",
        cwd = column_or(&columns, "cwd", "NULL"),
        branch = column_or(&columns, "branch", "NULL"),
        summary = column_or(&columns, "summary", "NULL"),
        updated = column_or(&columns, "updated_at", "NULL"),
        created = column_or(&columns, "created_at", "NULL"),
    );
    let mut statement = connection.prepare(&query)?;
    let mut query_rows = statement.query([])?;
    while let Some(row) = query_rows.next()? {
        let Some(id) = row.get::<_, Option<String>>(0)? else {
            continue;
        };
        let non_empty = |value: Option<String>| value.filter(|text| !text.trim().is_empty());
        let updated: Option<String> = row.get(4)?;
        let created: Option<String> = row.get(5)?;
        rows.insert(
            id,
            IndexRow {
                cwd: non_empty(row.get(1)?),
                branch: non_empty(row.get(2)?),
                summary: non_empty(row.get(3)?),
                updated: updated
                    .as_deref()
                    .and_then(parse_time_ms)
                    .or_else(|| created.as_deref().and_then(parse_time_ms)),
            },
        );
    }
    Ok(rows)
}

#[derive(Default)]
struct Events {
    cwd: Option<String>,
    branch: Option<String>,
    prompts: Vec<String>,
    newest: Option<i64>,
}

fn read_events(path: &Path) -> Result<Option<Events>, AgfError> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let content = read_head_tail(path, HEAD_BYTES, TAIL_BYTES).ok_or_else(|| {
        io::Error::other(format!("failed to read Copilot events {}", path.display()))
    })?;
    let mut events = Events::default();
    for (line, in_tail) in content
        .head
        .lines()
        .map(|line| (line, false))
        .chain(content.tail.lines().map(|line| (line, true)))
    {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if let Some(time) = event
            .get("timestamp")
            .and_then(Value::as_str)
            .and_then(parse_time_ms)
        {
            events.newest = events.newest.max(Some(time));
        }
        let data = &event["data"];
        let text = |value: &Value| {
            value
                .as_str()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        match event.get("type").and_then(Value::as_str) {
            Some("session.start" | "session.resume") => {
                if let Some(cwd) = text(&data["context"]["cwd"]) {
                    events.cwd = Some(cwd);
                }
                if let Some(branch) = text(&data["context"]["branch"]) {
                    events.branch = Some(branch);
                }
            }
            Some("session.context_changed") => {
                if let Some(cwd) = text(&data["cwd"]) {
                    events.cwd = Some(cwd);
                }
                if let Some(branch) = text(&data["branch"]) {
                    events.branch = Some(branch);
                }
            }
            Some("user.message") if !in_tail || events.prompts.is_empty() => {
                if events.prompts.len() < MAX_PROMPTS
                    && let Some(content) = text(&data["content"])
                {
                    events.prompts.push(content);
                }
            }
            _ => {}
        }
    }
    Ok(Some(events))
}

/// Minimal reader for the flat `workspace.yaml`: top-level `key: value`
/// scalars only. Nested keys, lists and block scalars are ignored.
fn read_workspace(path: &Path) -> Result<HashMap<String, String>, AgfError> {
    use std::io::Read;
    let mut values = HashMap::new();
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(values),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_WORKSPACE_BYTES).read_to_end(&mut bytes)?;
    for line in String::from_utf8_lossy(&bytes).lines() {
        if line.starts_with([' ', '\t', '#', '-']) {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() || value.starts_with(['|', '>', '[', '{', '&', '*']) {
            continue;
        }
        let value = unquote_yaml(value);
        if !value.is_empty() {
            values.insert(key.trim().to_string(), value);
        }
    }
    Ok(values)
}

fn unquote_yaml(value: &str) -> String {
    if let Some(inner) = value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')) {
        return inner.replace("''", "'");
    }
    if let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        // JSON string escapes are a subset of YAML double-quoted escapes.
        return serde_json::from_str::<String>(value).unwrap_or_else(|_| inner.to_string());
    }
    // Plain scalar: drop a trailing ` # comment`.
    match value.find(" #") {
        Some(index) => value[..index].trim_end().to_string(),
        None => value.to_string(),
    }
}

fn read_session(
    dir: &Path,
    id: String,
    index: &HashMap<String, IndexRow>,
) -> Result<Option<Session>, AgfError> {
    let events_path = dir.join("events.jsonl");
    let events = read_events(&events_path)?;
    let indexed = index.get(&id);
    let workspace = if indexed.is_some_and(|row| row.cwd.is_some()) {
        HashMap::new()
    } else {
        read_workspace(&dir.join("workspace.yaml"))?
    };
    let events = events.unwrap_or_default();
    let title = indexed
        .and_then(|row| row.summary.clone())
        .or_else(|| workspace.get("name").cloned())
        .or_else(|| workspace.get("summary").cloned());
    // A folder with no prompt is a session that was opened and abandoned.
    if events.prompts.is_empty() && title.is_none() {
        return Ok(None);
    }
    let cwd = indexed
        .and_then(|row| row.cwd.clone())
        .or(events.cwd)
        .or_else(|| workspace.get("cwd").cloned())
        .or_else(|| workspace.get("git_root").cloned())
        .unwrap_or_default();
    let branch = indexed
        .and_then(|row| row.branch.clone())
        .or(events.branch)
        .or_else(|| workspace.get("branch").cloned());
    let timestamp = indexed
        .and_then(|row| row.updated)
        .max(events.newest)
        .or_else(|| workspace.get("updated_at").and_then(|t| parse_time_ms(t)))
        .or_else(|| file_mtime_ms(&events_path))
        .or_else(|| file_mtime_ms(dir))
        .unwrap_or(0);
    let mut summaries = Vec::new();
    push_preview(&mut summaries, title.as_deref());
    push_prompt_previews(
        &mut summaries,
        events.prompts.iter().map(|p| Some(p.as_str())),
    );
    Ok(Some(Session {
        agent: Agent::Copilot,
        session_id: id,
        project_name: project_name_from_path(&cwd),
        project_path: cwd,
        summaries,
        timestamp,
        git_branch: branch,
        worktree: None,
        recap: None,
        // `copilot -p` runs carry no known marker; treat them as sessions.
        interactive: true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    const A: &str = "0f6c3c7e-1b7a-4a59-9a43-6b1f0b6f5a01";
    const B: &str = "1a2b3c4d-0000-4000-8000-000000000002";
    const C: &str = "2a2b3c4d-0000-4000-8000-000000000003";

    fn write_events(home: &Path, id: &str, events: &[Value]) {
        let dir = home.join("session-state").join(id);
        std::fs::create_dir_all(&dir).unwrap();
        let body: String = events.iter().map(|event| format!("{event}\n")).collect();
        std::fs::write(dir.join("events.jsonl"), body).unwrap();
    }

    fn start(cwd: &str, branch: &str, at: &str) -> Value {
        serde_json::json!({"type": "session.start", "id": "e1", "timestamp": at,
            "data": {"context": {"cwd": cwd, "branch": branch}}})
    }

    fn user(text: &str, at: &str) -> Value {
        serde_json::json!({"type": "user.message", "id": "e2", "parentId": "e1",
            "timestamp": at, "data": {"content": text, "source": "user"}})
    }

    fn find<'a>(sessions: &'a [Session], id: &str) -> &'a Session {
        sessions.iter().find(|s| s.session_id == id).unwrap()
    }

    #[test]
    fn command_and_injected_context_prompts_are_not_previews() {
        let home = TempDir::new("copilot-noise");
        write_events(
            home.path(),
            A,
            &[
                start("/work/app", "main", "2026-12-18T09:00:00.000Z"),
                user("/model", "2026-12-18T09:01:00Z"),
                user(
                    "<system-reminder>ctx</system-reminder>\nreal ask",
                    "2026-12-18T09:02:00Z",
                ),
            ],
        );
        write_events(
            home.path(),
            B,
            &[
                start("/work/app", "main", "2026-12-18T09:00:00.000Z"),
                user("/clear", "2026-12-18T09:01:00Z"),
            ],
        );
        let sessions = scan_from(home.path()).unwrap().sessions;
        assert_eq!(find(&sessions, A).summaries, ["real ask"]);
        assert_eq!(find(&sessions, B).summaries, ["/clear"]);
    }

    #[test]
    fn events_supply_cwd_branch_prompts_and_newest_activity() {
        let home = TempDir::new("copilot-events");
        write_events(
            home.path(),
            A,
            &[
                start("/work/app", "main", "2026-12-18T09:00:00.000Z"),
                user("  explain\nthe build ", "2026-12-18T09:01:00+00:00"),
                serde_json::json!("not an object"),
                serde_json::json!({"type": "session.context_changed",
                    "timestamp": "2026-12-18T09:12:44Z", "data": {"cwd": "/work/app/sub"}}),
                user("second", "2026-12-18T09:10:00Z"),
            ],
        );
        std::fs::write(
            home.path()
                .join("session-state")
                .join(A)
                .join("events.jsonl.bak"),
            b"ignored",
        )
        .unwrap();
        // Opened and abandoned: no prompt, no title.
        write_events(
            home.path(),
            B,
            &[start("/work/empty", "main", "2026-12-18T08:00:00Z")],
        );
        // Legacy flat transcript is not a resumable session folder.
        std::fs::write(
            home.path().join("session-state").join(format!("{C}.jsonl")),
            b"{}\n",
        )
        .unwrap();
        let sessions = scan_from(home.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.session_id, A);
        assert_eq!(session.project_path, "/work/app/sub");
        assert_eq!(session.git_branch.as_deref(), Some("main"));
        assert_eq!(session.summaries, ["explain the build", "second"]);
        assert_eq!(session.timestamp, 1_797_585_164_000);
        assert!(session.interactive);
    }

    #[test]
    fn index_rows_win_and_unindexed_folders_fall_back_to_workspace_yaml() {
        let home = TempDir::new("copilot-index");
        write_events(
            home.path(),
            A,
            &[user("indexed prompt", "2026-12-18T09:00:00Z")],
        );
        let dir_b = home.path().join("session-state").join(B);
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(
            dir_b.join("workspace.yaml"),
            "id: 1a2b\nname: 'Bob''s refactor'\ncwd: \"/work/b\"\nbranch: feat # current\n\
             summary: |\n  block scalar ignored\nnested:\n  cwd: /wrong\nupdated_at: 2026-12-18T07:00:00Z\n",
        )
        .unwrap();
        let db = home.path().join("session-store.db");
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer
            .execute_batch(&format!(
                "PRAGMA journal_mode=WAL;
                 CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT, repository TEXT,
                     host_type TEXT, branch TEXT, summary TEXT,
                     created_at TEXT DEFAULT (datetime('now')), updated_at TEXT DEFAULT (datetime('now')));
                 INSERT INTO sessions VALUES ('{A}', '/work/indexed', 'o/r', 'github', 'dev',
                     'Indexed title', '2026-12-18 08:00:00', '2026-12-18 09:12:44');
                 INSERT INTO sessions VALUES ('deleted-folder', '/work/gone', NULL, NULL, NULL,
                     'Gone', '2026-12-18 08:00:00', '2026-12-18 08:00:00');"
            ))
            .unwrap();
        let sessions = scan_from(home.path()).unwrap().sessions;
        assert_eq!(sessions.len(), 2, "rows without a folder are never offered");
        let indexed = find(&sessions, A);
        assert_eq!(indexed.project_path, "/work/indexed");
        assert_eq!(indexed.git_branch.as_deref(), Some("dev"));
        assert_eq!(indexed.summaries, ["Indexed title", "indexed prompt"]);
        assert_eq!(indexed.timestamp, 1_797_585_164_000);
        let fallback = find(&sessions, B);
        assert_eq!(fallback.project_path, "/work/b");
        assert_eq!(fallback.git_branch.as_deref(), Some("feat"));
        assert_eq!(fallback.summaries, ["Bob's refactor"]);
        assert_eq!(fallback.timestamp, 1_797_577_200_000);
    }

    #[test]
    fn older_index_schema_and_missing_store_degrade_cleanly() {
        let home = TempDir::new("copilot-old");
        assert!(scan_from(home.path()).unwrap().sessions.is_empty());
        write_events(home.path(), A, &[user("prompt", "2026-12-18T09:00:00Z")]);
        rusqlite::Connection::open(home.path().join("session-store.db"))
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT);
                 INSERT INTO sessions VALUES ('{A}', '/work/old');"
            ))
            .unwrap();
        let outcome = scan_from(home.path()).unwrap();
        assert!(outcome.complete);
        assert_eq!(outcome.sessions[0].project_path, "/work/old");
        assert_eq!(outcome.sessions[0].timestamp, 1_797_584_400_000);
    }

    #[test]
    fn unreadable_optional_index_falls_back_to_session_folders() {
        let home = TempDir::new("copilot-bad-index");
        write_events(
            home.path(),
            A,
            &[
                start("/work/app", "main", "2026-12-18T09:00:00Z"),
                user("still listed", "2026-12-18T09:01:00Z"),
            ],
        );
        std::fs::write(
            home.path().join("session-store.db"),
            b"not sqlite, just some text",
        )
        .unwrap();
        let outcome = scan_from(home.path()).unwrap();
        assert!(
            !outcome.complete,
            "an unread index is not cached as complete"
        );
        assert_eq!(outcome.sessions.len(), 1);
        let session = &outcome.sessions[0];
        assert_eq!(session.session_id, A);
        assert_eq!(session.project_path, "/work/app");
        assert_eq!(session.summaries, ["still listed"]);
    }

    #[test]
    fn yaml_scalars_unquote_like_yaml() {
        assert_eq!(unquote_yaml("'it''s'"), "it's");
        assert_eq!(unquote_yaml("\"a\\\"b\""), "a\"b");
        assert_eq!(unquote_yaml("plain # note"), "plain");
        assert_eq!(unquote_yaml("a#b"), "a#b");
    }
}
