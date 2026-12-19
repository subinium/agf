use serde::Deserialize;
use serde_json::Value;
use std::path::Path;
use walkdir::WalkDir;

use crate::error::AgfError;
use crate::model::{Agent, Session};
use crate::scanner::prompt::{self, Prompt};
use crate::scanner::{first_line_truncated, for_each_bounded_line, project_name_from_path};

const SUMMARY_MAX_CHARS: usize = 120;

/// Cap on bytes parsed per pi session file. Pi transcripts are usually small,
/// but a long-running session can grow to several MB. Reading every byte on a
/// cold scan — which the v5 `CACHE_VERSION` bump forces once on upgrade —
/// repeats the v0.10.1 heavy-log stall that `read_head_tail` was added to
/// prevent for Claude. The header (id/cwd/timestamp) is the first line so it
/// is always read; this only bounds how many prompt summaries are collected
/// from pathologically large sessions.
const MAX_PARSE_BYTES: usize = 512 * 1024;
const MAX_LINE_BYTES: usize = 256 * 1024;

#[derive(Deserialize)]
struct PiSessionHeader {
    #[serde(rename = "type")]
    entry_type: Option<String>,
    id: Option<String>,
    timestamp: Option<String>,
    cwd: Option<String>,
}

pub fn scan() -> Result<Vec<Session>, AgfError> {
    let sessions_dir = crate::config::pi_sessions_dir()?;
    scan_from(&sessions_dir, Agent::Pi, None)
}

pub(crate) fn scan_from(
    sessions_dir: &Path,
    agent: Agent,
    max_depth: Option<usize>,
) -> Result<Vec<Session>, AgfError> {
    scan_from_with(sessions_dir, agent, max_depth, |_, _| {})
}

/// [`scan_from`], calling `refine` with each parsed session and the
/// transcript it was read from, so pi-based scanners can read more from that
/// same file instead of rebuilding its path from untrusted header fields.
pub(crate) fn scan_from_with(
    sessions_dir: &Path,
    agent: Agent,
    max_depth: Option<usize>,
    mut refine: impl FnMut(&Path, &mut Session),
) -> Result<Vec<Session>, AgfError> {
    if !sessions_dir.exists() {
        return Ok(Vec::new());
    }

    let mut sessions = Vec::new();
    let mut walker = WalkDir::new(sessions_dir);
    if let Some(depth) = max_depth {
        walker = walker.max_depth(depth);
    }

    for entry in walker {
        let entry = entry.map_err(std::io::Error::other)?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }

        if let Some(mut session) = parse_session(path, agent)? {
            refine(path, &mut session);
            sessions.push(session);
        }
    }

    // Sort by timestamp desc. Pi supports resuming a specific session by id,
    // so keep older sessions from the same project selectable.
    sessions.sort_by_key(|s| std::cmp::Reverse(s.timestamp));

    Ok(sessions)
}

fn parse_session(path: &Path, agent: Agent) -> Result<Option<Session>, AgfError> {
    let mut header = None;
    let mut prompts = Vec::new();
    let read_ok = for_each_bounded_line(path, MAX_PARSE_BYTES, MAX_LINE_BYTES, |line| {
        if let Ok(value) = serde_json::from_slice::<Value>(line) {
            if header.is_none() && value.get("type").and_then(Value::as_str) == Some("session") {
                header = serde_json::from_slice::<PiSessionHeader>(line).ok();
            }

            if let Some(prompt) = extract_user_summary(&value) {
                prompts.push(prompt);
            }
        }
    });
    if !read_ok {
        return Err(
            std::io::Error::other(format!("failed to read pi session {}", path.display())).into(),
        );
    }

    let Some(header) = header else {
        return Ok(None);
    };
    if header.entry_type.as_deref() != Some("session") {
        return Ok(None);
    }

    let (Some(session_id), Some(cwd)) = (header.id, header.cwd) else {
        return Ok(None);
    };
    // pi's session-header timestamp is the CREATION time and never advances as
    // the session is used. The transcript file is appended on every turn, so
    // its mtime tracks last activity — take the max of the two so a
    // recently-used old session sorts by when it was last touched, not created.
    let header_ts = header
        .timestamp
        .and_then(|t| crate::time::parse_rfc3339_ms(&t));
    let file_mtime = path
        .metadata()
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64);
    // `Option<i64>` orders `None` below every `Some`, so this is just "the
    // newer of the two, whichever is present".
    let timestamp = header_ts.max(file_mtime).unwrap_or(0);

    let project_name = project_name_from_path(&cwd);
    // Slash commands and injected context only label a session that has no
    // real prompt at all.
    let summaries = prompt::prefer_real(prompts);

    Ok(Some(Session {
        agent,
        session_id,
        project_name,
        project_path: cwd,
        summaries,
        timestamp,
        git_branch: None,
        worktree: None,
        recap: None,
        interactive: true,
    }))
}

fn extract_user_summary(value: &Value) -> Option<Prompt> {
    if value.get("type").and_then(Value::as_str) != Some("message") {
        return None;
    }

    let message = value.get("message")?;
    if message.get("role").and_then(Value::as_str) != Some("user") {
        return None;
    }

    let mut parts = Vec::new();
    collect_text_parts(message.get("content")?, &mut parts);
    prompt::map_text(prompt::classify_parts(parts)?, |text| {
        first_line_truncated(text, SUMMARY_MAX_CHARS)
    })
}

fn collect_text_parts<'a>(content: &'a Value, parts: &mut Vec<&'a str>) {
    match content {
        Value::String(text) => parts.push(text),
        Value::Array(items) => {
            for item in items {
                collect_text_parts(item, parts);
            }
        }
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("text") {
                parts.push(text);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;

    /// Write a standalone pi session JSONL to a unique temp path and return it.
    /// Tests that exercise `parse_session` directly don't need to redirect
    /// `$HOME`, so they stay portable — `dirs::home_dir()` only honors a `HOME`
    /// override on Unix (Windows resolves via the Known Folder API).
    fn temp_session_file(name: &str, lines: &[&str]) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "agf-pi-{name}-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut file = fs::File::create(&path).unwrap();
        for line in lines {
            writeln!(file, "{line}").unwrap();
        }
        path
    }

    #[test]
    fn parse_session_extracts_user_messages_as_summaries() {
        let path = temp_session_file(
            "user-summary",
            &[
                r#"{"type":"session","id":"session-with-summary","timestamp":"2026-05-01T00:00:00Z","cwd":"/tmp/project"}"#,
                r#"{"type":"model_change","id":"model"}"#,
                r#"{"type":"message","message":{"role":"bashExecution","content":[{"type":"text","text":"cargo test"}]}}"#,
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"发布pip版本\n后续细节不用进入列表标题"}]}}"#,
                r#"{"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"done"}]}}"#,
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"再发一个版本"}]}}"#,
            ],
        );

        let session = parse_session(&path, Agent::Pi);
        let _ = fs::remove_file(&path);

        let session = session
            .expect("session file should be readable")
            .expect("session header should parse");
        assert_eq!(session.session_id, "session-with-summary");
        assert_eq!(session.summaries, vec!["发布pip版本", "再发一个版本"]);
    }

    #[test]
    fn parse_session_skips_commands_and_injected_context() {
        let path = temp_session_file(
            "noise",
            &[
                r#"{"type":"session","id":"noise","timestamp":"2026-05-01T00:00:00Z","cwd":"/tmp/project"}"#,
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"/model"}]}}"#,
                r#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"<system-reminder>ctx</system-reminder>"},{"type":"text","text":"real ask"}]}}"#,
                r#"{"type":"message","message":{"role":"user","content":"[Request interrupted by user]"}}"#,
            ],
        );
        let session = parse_session(&path, Agent::Pi).unwrap().unwrap();
        let _ = fs::remove_file(&path);
        assert_eq!(session.summaries, ["real ask"]);
    }

    #[test]
    fn parse_session_stops_at_byte_budget() {
        // Header on line 1, then user messages whose raw bytes far exceed
        // MAX_PARSE_BYTES so the read loop has to break early.
        let big_text = "x".repeat(2000); // ~2 KiB per line
        let mut lines = vec![
            r#"{"type":"session","id":"big","timestamp":"2026-05-01T00:00:00Z","cwd":"/tmp/project"}"#
                .to_string(),
        ];
        // Distinct prompts: identical summaries are deduplicated.
        for i in 0..400 {
            lines.push(format!(
                r#"{{"type":"message","message":{{"role":"user","content":[{{"type":"text","text":"{i} {big_text}"}}]}}}}"#
            )); // ~800 KiB total
        }
        let line_refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let path = temp_session_file("byte-budget", &line_refs);

        let session = parse_session(&path, Agent::Pi);
        let _ = fs::remove_file(&path);

        let session = session
            .expect("session file should be readable")
            .expect("header on line 1 should parse within the budget");
        assert_eq!(session.session_id, "big");
        // The 512 KiB budget stops collection before all 400 prompts are read.
        assert!(
            session.summaries.len() < 400,
            "expected the byte budget to cap summaries, got {}",
            session.summaries.len()
        );
    }

    /// Regression: a single line with invalid UTF-8 bytes used to abort the
    /// entire per-line loop via `reader.lines().map_while(Result::ok)`. If the
    /// bad line preceded the session header, the whole session was silently
    /// dropped. The fix skips just the bad line and keeps iterating, so the
    /// header on line 2 is captured and the user prompt on line 3 still
    /// surfaces. Same bug class as the cursor `.ok()?` fix in v0.11.3.
    #[test]
    fn parse_session_skips_invalid_utf8_lines() {
        let pid = std::process::id();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("agf-pi-badutf8-{pid}-{ts}.jsonl"));
        let _ = fs::remove_file(&path);

        let mut bytes: Vec<u8> = Vec::new();
        // Line 1: a truncated multibyte sequence — `BufReader::lines()` returns
        // `Err(InvalidData)` for this row.
        bytes.extend_from_slice(&[0xC3, 0x28]);
        bytes.push(b'\n');
        // Line 2: valid session header.
        bytes.extend_from_slice(
            br#"{"type":"session","id":"recovered","timestamp":"2026-05-29T00:00:00Z","cwd":"/tmp/project"}"#,
        );
        bytes.push(b'\n');
        // Line 3: valid user message.
        bytes.extend_from_slice(
            br#"{"type":"message","message":{"role":"user","content":[{"type":"text","text":"after garbage"}]}}"#,
        );
        fs::write(&path, &bytes).unwrap();

        let session = parse_session(&path, Agent::Pi);
        let _ = fs::remove_file(&path);

        let session = session
            .expect("session file should be readable")
            .expect("session should surface despite invalid UTF-8 on line 1");
        assert_eq!(session.session_id, "recovered");
        assert_eq!(session.summaries, vec!["after garbage"]);
    }

    /// `scan()` walks `$HOME/.pi/agent/sessions`; redirecting the home dir via
    /// the `HOME` env var only works on Unix, so the dir-walk + multi-session
    /// (dedup-removal) coverage is gated to Unix.
    #[cfg(unix)]
    #[test]
    fn scan_keeps_multiple_sessions_from_same_project() {
        use std::sync::{Mutex, OnceLock};
        static HOME_LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        let _guard = HOME_LOCK.get_or_init(|| Mutex::new(())).lock().unwrap();

        let old_home = std::env::var_os("HOME");
        let home = std::env::temp_dir().join(format!(
            "agf-pi-scan-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let session_dir = home.join(".pi/agent/sessions/--tmp-project--");
        fs::create_dir_all(&session_dir).unwrap();
        // `old-session` has the OLDER creation header but the NEWER file mtime
        // (it was resumed/used more recently); `new-session` was created later
        // but not touched since. Sorting is by last activity (max of header ts
        // and file mtime), so old-session must rank ABOVE new-session — proving
        // we no longer sort pi sessions by their immutable creation timestamp.
        use std::time::{Duration, SystemTime};
        for (file, id, ts, mtime_secs) in [
            (
                "old.jsonl",
                "old-session",
                "2026-05-01T00:00:00Z",
                1_800_000_000u64,
            ),
            (
                "new.jsonl",
                "new-session",
                "2026-05-02T00:00:00Z",
                1_790_000_000u64,
            ),
        ] {
            let mut f = fs::File::create(session_dir.join(file)).unwrap();
            writeln!(
                f,
                r#"{{"type":"session","id":"{id}","timestamp":"{ts}","cwd":"/tmp/project"}}"#
            )
            .unwrap();
            f.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(mtime_secs))
                .unwrap();
        }
        // Serialized by the HOME_LOCK guard above.
        unsafe { std::env::set_var("HOME", &home) };

        let sessions = scan().unwrap();

        if let Some(old_home) = old_home {
            // Serialized by the HOME_LOCK guard above.
            unsafe { std::env::set_var("HOME", old_home) };
        } else {
            // Serialized by the HOME_LOCK guard above.
            unsafe { std::env::remove_var("HOME") };
        }

        let ids: Vec<_> = sessions.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, vec!["old-session", "new-session"]);
    }
}
