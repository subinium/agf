//! Read-only helpers shared by the SQLite / JSON metadata scanners (Goose,
//! Copilot, Kilo, Cline, Crush, Vibe, Droid, Rovo).
//!
//! Every provider store here is owned by a process that may be writing it
//! while AGF scans, so connections are read-only, query-only and short-lived,
//! and schema drift degrades to fewer fields instead of a panic.

use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::error::AgfError;

use super::{char_prefix, collapse_whitespace};

/// Width of one prompt/title preview row.
pub(crate) const PREVIEW_CHARS: usize = 160;
/// Characters SQLite may hand back for one title or prompt before Rust trims
/// it to `PREVIEW_CHARS`; keeps a pasted multi-MB prompt out of memory.
pub(crate) const SQL_TEXT_CHARS: i64 = 1024;
/// Values above this are milliseconds; at or below, seconds (year 2286).
const MILLISECOND_THRESHOLD: i64 = 10_000_000_000;

/// Open a provider database without ever writing to it. WAL readers never
/// block the provider's writer; the busy timeout only covers a checkpoint.
pub(crate) fn open_read_only(path: &Path) -> Result<Connection, AgfError> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(std::time::Duration::from_millis(1500))?;
    connection.pragma_update(None, "query_only", true)?;
    Ok(connection)
}

/// Column names of `table`; empty when the table does not exist.
pub(crate) fn table_columns(
    connection: &Connection,
    table: &str,
) -> Result<HashSet<String>, AgfError> {
    let mut statement = connection.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let columns = statement
        .query_map([table], |row| row.get::<_, String>(0))?
        .collect::<Result<HashSet<_>, _>>()?;
    Ok(columns)
}

/// `name` when the column exists, otherwise a SQL fallback expression.
pub(crate) fn column_or<'a>(
    columns: &HashSet<String>,
    name: &'a str,
    fallback: &'a str,
) -> &'a str {
    if columns.contains(name) {
        name
    } else {
        fallback
    }
}

/// Unix seconds or milliseconds to milliseconds.
pub(crate) fn epoch_to_ms(value: i64) -> i64 {
    if value.unsigned_abs() > MILLISECOND_THRESHOLD as u64 {
        value
    } else {
        value.saturating_mul(1000)
    }
}

/// Parse a stored timestamp: RFC 3339, SQLite `datetime('now')` text (UTC),
/// or a numeric epoch in seconds or milliseconds.
pub(crate) fn parse_time_ms(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(number) = text.parse::<i64>() {
        return Some(epoch_to_ms(number));
    }
    crate::time::parse_rfc3339_ms(text)
        .or_else(|| crate::time::parse_offset_datetime_ms(text))
        // Offset-free text is UTC: SQLite CURRENT_TIMESTAMP / datetime('now').
        .or_else(|| crate::time::parse_naive_utc_ms(text))
}

/// Timestamp from a JSON number (seconds or ms) or string.
pub(crate) fn json_time_ms(value: &serde_json::Value) -> Option<i64> {
    match value {
        serde_json::Value::Number(number) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64))
            .map(epoch_to_ms),
        serde_json::Value::String(text) => parse_time_ms(text),
        _ => None,
    }
}

pub(crate) fn file_mtime_ms(path: &Path) -> Option<i64> {
    path.metadata()
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
}

/// One-line, bounded preview of a title or prompt.
pub(crate) fn preview(text: &str) -> Option<String> {
    let collapsed = collapse_whitespace(text);
    if collapsed.is_empty() {
        None
    } else if collapsed.chars().count() > PREVIEW_CHARS {
        Some(format!("{}…", char_prefix(&collapsed, PREVIEW_CHARS)))
    } else {
        Some(collapsed)
    }
}

/// Append a preview unless it is empty or already present.
pub(crate) fn push_preview(summaries: &mut Vec<String>, text: Option<&str>) {
    if let Some(line) = text.and_then(preview)
        && !summaries.contains(&line)
    {
        summaries.push(line);
    }
}

/// Append previews of user prompts after any titles already in
/// `summaries`. Injected context is dropped and slash commands are skipped,
/// except that the first command is kept when the session would otherwise
/// have no summary at all.
pub(crate) fn push_prompt_previews<'a>(
    summaries: &mut Vec<String>,
    prompts: impl IntoIterator<Item = Option<&'a str>>,
) {
    let mut command = None;
    for text in prompts.into_iter().flatten() {
        match super::prompt::classify(text) {
            Some(super::prompt::Prompt::Real(text)) => push_preview(summaries, Some(&text)),
            Some(super::prompt::Prompt::Command(text)) => {
                command.get_or_insert(text);
            }
            None => {}
        }
    }
    if summaries.is_empty() {
        push_preview(summaries, command.as_deref());
    }
}

/// Read a small JSON document. `Ok(None)` when it is missing, oversized or
/// malformed (one bad record must not fail the whole scan); `Err` only for
/// I/O errors on a file that exists.
pub(crate) fn read_json_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<serde_json::Value>, std::io::Error> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Ok(None);
    }
    Ok(serde_json::from_slice(&bytes).ok())
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    /// Fresh empty directory under the system temp dir, removed on drop.
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "agf-{label}-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub(crate) fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_accept_sqlite_text_rfc3339_and_both_epoch_units() {
        let expected = 1_797_585_164_000; // 2026-12-18T09:12:44Z
        for text in [
            "2026-12-18 09:12:44",
            "2026-12-18T09:12:44",
            "2026-12-18T09:12:44Z",
            "2026-12-18T09:12:44+00:00",
            "2026-12-18T18:12:44+09:00",
            "2026-12-18 09:12:44+00:00",
            "1797585164",
            "1797585164000",
        ] {
            assert_eq!(parse_time_ms(text), Some(expected), "{text}");
        }
        assert_eq!(
            parse_time_ms("2026-12-18 09:12:44.250"),
            Some(expected + 250)
        );
        assert_eq!(parse_time_ms(""), None);
        assert_eq!(parse_time_ms("yesterday"), None);
        assert_eq!(epoch_to_ms(1_797_585_164), expected);
        assert_eq!(epoch_to_ms(expected), expected);
        assert_eq!(
            json_time_ms(&serde_json::json!(1_797_585_164)),
            Some(expected)
        );
        assert_eq!(json_time_ms(&serde_json::json!(expected)), Some(expected));
        assert_eq!(
            json_time_ms(&serde_json::json!("2026-12-18T09:12:44Z")),
            Some(expected)
        );
        assert_eq!(json_time_ms(&serde_json::json!(null)), None);
    }

    #[test]
    fn previews_are_single_line_bounded_and_deduplicated() {
        let mut summaries = Vec::new();
        push_preview(&mut summaries, Some("  fix\n the   parser "));
        push_preview(&mut summaries, Some("fix the parser"));
        push_preview(&mut summaries, Some("   "));
        push_preview(&mut summaries, None);
        assert_eq!(summaries, ["fix the parser"]);
        let long = preview(&"\u{d55c}".repeat(500)).unwrap();
        assert_eq!(long.chars().count(), PREVIEW_CHARS + 1);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn prompt_previews_skip_commands_and_context_unless_nothing_else() {
        let mut summaries = vec!["Title".to_string()];
        push_prompt_previews(
            &mut summaries,
            [
                Some("/model"),
                Some("<system-reminder>ctx</system-reminder>\nreal   ask"),
                None,
                Some("[Request interrupted by user]"),
            ],
        );
        assert_eq!(summaries, ["Title", "real ask"]);

        let mut summaries = vec!["Title".to_string()];
        push_prompt_previews(&mut summaries, [Some("/clear")]);
        assert_eq!(summaries, ["Title"]);

        let mut summaries = Vec::new();
        push_prompt_previews(&mut summaries, [Some("/clear"), Some("/exit")]);
        assert_eq!(summaries, ["/clear"]);
    }

    #[test]
    fn read_only_connections_refuse_writes_and_report_missing_tables() {
        let dir = test_support::TempDir::new("store-util");
        let path = dir.path().join("fixture.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t (a TEXT, b TEXT);")
            .unwrap();
        let reader = open_read_only(&path).unwrap();
        assert_eq!(
            table_columns(&reader, "t").unwrap(),
            HashSet::from(["a".to_string(), "b".to_string()])
        );
        assert!(table_columns(&reader, "missing").unwrap().is_empty());
        assert!(
            reader
                .execute("INSERT INTO t VALUES ('x', 'y')", [])
                .is_err()
        );
        let columns = table_columns(&reader, "t").unwrap();
        assert_eq!(column_or(&columns, "a", "NULL"), "a");
        assert_eq!(column_or(&columns, "c", "NULL"), "NULL");
    }

    #[test]
    fn bounded_json_reader_skips_oversized_and_malformed_documents() {
        let dir = test_support::TempDir::new("store-json");
        let good = dir.path().join("good.json");
        std::fs::write(&good, br#"{"a":1}"#).unwrap();
        assert_eq!(
            read_json_bounded(&good, 64).unwrap(),
            Some(serde_json::json!({"a":1}))
        );
        assert_eq!(read_json_bounded(&good, 3).unwrap(), None);
        std::fs::write(&good, b"{not json").unwrap();
        assert_eq!(read_json_bounded(&good, 64).unwrap(), None);
        assert_eq!(
            read_json_bounded(&dir.path().join("missing.json"), 64).unwrap(),
            None
        );
    }
}
