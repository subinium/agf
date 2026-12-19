//! OpenCode (`opencode.db`) and its fork Kilo Code (`kilo.db`) share one
//! schema: `session(id, project_id, parent_id, slug, directory, title,
//! version, time_created, time_updated, time_archived, ...)` with later
//! additions (`workspace_id`, `path`, `agent`, `model`, `metadata`). Times
//! are Unix milliseconds. Optional columns are probed so a schema bump (Kilo
//! v2 migrates the file in place) degrades instead of failing.

use std::path::Path;

use rusqlite::Connection;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::project_name_from_path;
use super::store_util::{column_or, open_read_only, table_columns};

const MAX_TITLE_CHARS: i64 = 200;
const MAX_CHILD_TITLES: i64 = 10;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_db(
        &crate::config::opencode_data_dir()?.join("opencode.db"),
        Agent::OpenCode,
    )
}

/// Scan one OpenCode-schema database for `agent` (OpenCode or Kilo).
pub(crate) fn scan_db(db_path: &Path, agent: Agent) -> Result<Vec<Session>, AgfError> {
    if !db_path.try_exists()? {
        return Ok(Vec::new());
    }
    scan_connection(&open_read_only(db_path)?, agent)
}

fn scan_connection(conn: &Connection, agent: Agent) -> Result<Vec<Session>, AgfError> {
    let columns = table_columns(conn, "session")?;
    if !columns.contains("id") || !columns.contains("directory") {
        return Err(std::io::Error::other(format!(
            "{agent} database has no recognizable session table"
        ))
        .into());
    }
    // Table-qualified column, or NULL when this schema lacks it.
    let column = |table: &str, name: &str| match column_or(&columns, name, "NULL") {
        "NULL" => "NULL".to_string(),
        name => format!("{table}.{name}"),
    };
    let updated_name = if columns.contains("time_updated") {
        "time_updated"
    } else {
        "time_created"
    };
    // Kilo imports Claude Code / Codex transcripts and records the source
    // under `metadata.migrate`; agf already lists the originals.
    let imported = if columns.contains("metadata") {
        "COALESCE(CASE WHEN json_valid(s.metadata) \
          THEN json_type(s.metadata, '$.migrate') = 'object' END, 0)"
    } else {
        "0"
    };
    // Fetch top-level sessions only (parent_id IS NULL).
    // Bound each title and the child count before aggregation, so SQLite and
    // Rust never materialize an unbounded title blob. JSON preserves literal
    // delimiters; the timestamp/id ordering also makes tied children stable.
    let query = format!(
        "SELECT CAST(s.id AS TEXT), substr({title}, 1, ?1), CAST(s.directory AS TEXT), \
                {updated}, \
                (SELECT json_group_array(title) FROM ( \
                    SELECT substr({sub_title}, 1, ?1) AS title FROM session sub \
                    WHERE {sub_parent} = s.id AND {sub_title} IS NOT NULL \
                    ORDER BY {sub_updated} DESC, sub.id ASC LIMIT ?2 \
                )) \
         FROM session s \
         WHERE {archived} IS NULL AND {parent} IS NULL AND NOT {imported} \
         ORDER BY {updated} DESC, s.id ASC",
        title = column("s", "title"),
        sub_title = column("sub", "title"),
        updated = column("s", updated_name),
        sub_updated = column("sub", updated_name),
        parent = column("s", "parent_id"),
        sub_parent = column("sub", "parent_id"),
        archived = column("s", "time_archived"),
    );
    let mut stmt = conn.prepare(&query)?;

    let rows = stmt.query_map([MAX_TITLE_CHARS, MAX_CHILD_TITLES], |row| {
        let id: Option<String> = row.get(0)?;
        let title: Option<String> = row.get(1)?;
        let directory: Option<String> = row.get(2)?;
        let time_updated: Option<i64> = row.get(3).unwrap_or(None);
        let sub_titles: Option<String> = row.get(4)?;
        Ok((id, title, directory, time_updated, sub_titles))
    })?;
    let mut sessions = Vec::new();
    for row in rows {
        let (id, title, directory, time_updated, sub_titles) = row?;
        let Some(id) = id.filter(|id| !id.is_empty()) else {
            continue;
        };
        let title = title.unwrap_or_default();
        let directory = platform_path(directory.unwrap_or_default());
        let time_updated = time_updated.unwrap_or(0);
        let project_name = project_name_from_path(&directory);

        // Parent title first, then deduplicated subagent titles.
        let mut summaries: Vec<String> = Vec::new();
        if !title.is_empty() {
            summaries.push(title);
        }
        if let Some(ref blob) = sub_titles {
            let mut seen = std::collections::HashSet::new();
            for title in serde_json::from_str::<Vec<String>>(blob)? {
                let title = title.trim();
                if !title.is_empty() && seen.insert(title.to_string()) {
                    summaries.push(title.to_string());
                }
            }
        }

        sessions.push(Session {
            agent,
            session_id: id,
            project_name,
            project_path: directory,
            summaries,
            timestamp: time_updated,
            git_branch: None,
            worktree: None,
            recap: None,
            interactive: true,
        });
    }

    Ok(sessions)
}

/// Both store Windows directories with forward slashes (`C:/x`, `//host`).
fn platform_path(directory: String) -> String {
    let bytes = directory.as_bytes();
    let windows_storage = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && bytes[2] == b'/')
        || directory.starts_with("//");
    if cfg!(windows) && windows_storage {
        directory.replace('/', "\\")
    } else {
        directory
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE session (
                id TEXT PRIMARY KEY, title TEXT, directory TEXT,
                time_updated INTEGER, time_archived INTEGER, parent_id TEXT
             );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn titles_are_bounded_before_aggregation_and_children_are_deterministic() {
        let conn = fixture();
        let parent_title = "\u{89aa}".repeat(700_000);
        conn.execute(
            "INSERT INTO session VALUES ('parent', ?1, '/work/project', 100, NULL, NULL)",
            [&parent_title],
        )
        .unwrap();
        for index in (0..64).rev() {
            let title = format!(
                "child {index:02} ||| \"quoted\" {}",
                "\u{754c}".repeat(8192)
            );
            conn.execute(
                "INSERT INTO session VALUES (?1, ?2, '/work/project', 50, NULL, 'parent')",
                rusqlite::params![format!("child-{index:02}"), title],
            )
            .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO session VALUES ('sibling', 'Sibling', '/work/sibling', 90, NULL, NULL);
             INSERT INTO session VALUES ('archived', 'Hidden', '/work/hidden', 110, 1, NULL);",
        )
        .unwrap();

        for reverse in [false, true] {
            conn.pragma_update(None, "reverse_unordered_selects", reverse)
                .unwrap();
            let sessions = scan_connection(&conn, Agent::OpenCode).unwrap();
            assert_eq!(sessions.len(), 2);
            assert_eq!(sessions[1].session_id, "sibling");
            let parent = &sessions[0];
            assert_eq!(parent.summaries.len(), 11);
            assert_eq!(parent.summaries[0], "\u{89aa}".repeat(200));
            for (index, title) in parent.summaries[1..].iter().enumerate() {
                assert!(title.starts_with(&format!("child {index:02} ||| \"quoted\" ")));
                assert_eq!(title.chars().count(), 200);
                assert!(title.len() <= 4 * 200);
            }
            assert_eq!(parent.timestamp, 100);
        }
    }

    /// Kilo's current schema, including the later `metadata` column.
    fn kilo_db(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE session (
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL, workspace_id TEXT, parent_id TEXT,
                slug TEXT NOT NULL, directory TEXT NOT NULL, path TEXT, title TEXT NOT NULL,
                version TEXT NOT NULL, metadata TEXT, agent TEXT, model TEXT,
                time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL,
                time_compacting INTEGER, time_archived INTEGER
             );",
        )
        .unwrap();
        conn
    }

    #[test]
    fn kilo_skips_imported_transcripts_and_keeps_its_own_sessions() {
        let dir = crate::scanner::store_util::test_support::TempDir::new("kilo");
        let path = dir.path().join("kilo.db");
        let conn = kilo_db(&path);
        conn.execute_batch(
            r#"INSERT INTO session (id, project_id, parent_id, slug, directory, title, version, metadata, time_created, time_updated)
               VALUES ('ses_native', 'p', NULL, 's', '/work/kilo', 'Native work', '1', NULL, 1, 1797585164000),
                      ('ses_meta', 'p', NULL, 's', '/work/kilo', 'Other metadata', '1', '{"note":1}', 1, 1797585000000),
                      ('ses_bad_meta', 'p', NULL, 's', '/work/kilo', 'Bad metadata', '1', 'not json', 1, 1797584000000),
                      ('ses_claude', 'p', NULL, 's', '/work/kilo', 'Imported', '1',
                       '{"migrate":{"format":"claude","id":"u-1","path":"/x","time":1}}', 1, 1797586000000),
                      ('ses_child', 'p', 'ses_native', 's', '/work/kilo', 'Child task', '1', NULL, 1, 1797584000000);"#,
        )
        .unwrap();
        let sessions = scan_db(&path, Agent::Kilo).unwrap();
        let ids: Vec<_> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["ses_native", "ses_meta", "ses_bad_meta"]);
        assert!(
            sessions
                .iter()
                .all(|s| s.agent == Agent::Kilo && s.interactive)
        );
        assert_eq!(sessions[0].summaries, ["Native work", "Child task"]);
        assert_eq!(sessions[0].timestamp, 1_797_585_164_000);
        assert_eq!(sessions[0].project_name, "kilo");
        // Missing store: not installed.
        assert!(
            scan_db(&dir.path().join("absent.db"), Agent::Kilo)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn older_schema_without_optional_columns_still_lists_sessions() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, time_created INTEGER);
             INSERT INTO session VALUES ('ses_old', '/work/old', 1797585164000);",
        )
        .unwrap();
        let sessions = scan_connection(&conn, Agent::Kilo).unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(sessions[0].summaries.is_empty());
        assert_eq!(
            sessions[0].timestamp, 1_797_585_164_000,
            "time_created fallback"
        );
        let broken = Connection::open_in_memory().unwrap();
        broken
            .execute_batch("CREATE TABLE other (x INTEGER);")
            .unwrap();
        assert!(scan_connection(&broken, Agent::Kilo).is_err());
    }

    #[test]
    fn child_titles_keep_existing_trim_and_dedup_semantics() {
        let conn = fixture();
        conn.execute_batch(
            "INSERT INTO session VALUES ('parent', 'Same', '/work/project', 100, NULL, NULL);
             INSERT INTO session VALUES ('a', ' Same ', '', 50, NULL, 'parent');
             INSERT INTO session VALUES ('b', 'Same', '', 50, NULL, 'parent');
             INSERT INTO session VALUES ('c', '   ', '', 50, NULL, 'parent');
             INSERT INTO session VALUES ('d', NULL, '', 50, NULL, 'parent');
             INSERT INTO session VALUES ('e', 'Literal ||| title', '', 50, NULL, 'parent');",
        )
        .unwrap();
        assert_eq!(
            scan_connection(&conn, Agent::OpenCode).unwrap()[0].summaries,
            ["Same", "Same", "Literal ||| title"]
        );
    }
}
