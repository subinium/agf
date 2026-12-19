//! Factory Droid (`droid`): `~/.factory/sessions/<encoded cwd>/<uuid>.jsonl`
//! (since 0.26.7) or flat `~/.factory/sessions/<uuid>.jsonl` (older), each
//! beside a `<uuid>.settings.json` that is not needed here.
//!
//! The first line is `{"type":"session_start","id","title","cwd","lastCwd"?,
//! "parent"?,"callingSessionId"?}`; later lines are `{"type":"message","id",
//! "timestamp","message":{"role","content":[blocks]}}`. A session with
//! `callingSessionId` was started by another session (a subagent).

use std::io;
use std::path::Path;

use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::store_util::{file_mtime_ms, parse_time_ms, push_preview, push_prompt_previews};
use super::{project_name_from_path, read_head_tail};

const HEAD_BYTES: u64 = 256 * 1024;
const TAIL_BYTES: u64 = 64 * 1024;
const MAX_PROMPTS: usize = 3;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_from(&crate::config::droid_sessions_dir()?)
}

pub(crate) fn scan_from(root: &Path) -> Result<Vec<Session>, AgfError> {
    if !root.try_exists()? {
        return Ok(Vec::new());
    }
    let mut sessions = Vec::new();
    // Depth 1: legacy flat files; depth 2: per-cwd folders.
    for entry in walkdir::WalkDir::new(root).min_depth(1).max_depth(2) {
        let entry = entry.map_err(io::Error::other)?;
        let path = entry.path();
        if !entry.file_type().is_file()
            || path.extension().and_then(|ext| ext.to_str()) != Some("jsonl")
        {
            continue;
        }
        if let Some(session) = parse_session(path)? {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

fn non_empty(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// Plain text of a user message: a string, or the `text` blocks of an array.
fn message_text(content: &Value) -> Option<String> {
    match content {
        Value::String(text) => Some(text.clone()),
        Value::Array(blocks) => {
            let text: Vec<&str> = blocks
                .iter()
                .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|block| block.get("text").and_then(Value::as_str))
                .collect();
            (!text.is_empty()).then(|| text.join(" "))
        }
        _ => None,
    }
}

fn parse_session(path: &Path) -> Result<Option<Session>, AgfError> {
    let content = read_head_tail(path, HEAD_BYTES, TAIL_BYTES).ok_or_else(|| {
        io::Error::other(format!("failed to read Droid session {}", path.display()))
    })?;
    let mut header: Option<Value> = None;
    let mut prompts = Vec::new();
    let mut newest = None;
    for line in content.head.lines().chain(content.tail.lines()) {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match record.get("type").and_then(Value::as_str) {
            Some("session_start") if header.is_none() => header = Some(record),
            Some("message") => {
                if let Some(time) = record
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_time_ms)
                {
                    newest = newest.max(Some(time));
                }
                let message = &record["message"];
                if prompts.len() < MAX_PROMPTS
                    && message.get("role").and_then(Value::as_str) == Some("user")
                    && let Some(text) = message.get("content").and_then(message_text)
                {
                    prompts.push(text);
                }
            }
            _ => {}
        }
    }
    let Some(header) = header else {
        return Ok(None);
    };
    let Some(id) = non_empty(&header["id"]) else {
        return Ok(None);
    };
    let cwd = non_empty(&header["lastCwd"])
        .or_else(|| non_empty(&header["cwd"]))
        .unwrap_or_default();
    let mut summaries = Vec::new();
    push_preview(&mut summaries, non_empty(&header["title"]).as_deref());
    push_prompt_previews(&mut summaries, prompts.iter().map(|p| Some(p.as_str())));
    let timestamp = newest.or_else(|| file_mtime_ms(path)).unwrap_or(0);
    Ok(Some(Session {
        agent: Agent::Droid,
        session_id: id,
        project_name: project_name_from_path(&cwd),
        project_path: cwd,
        summaries,
        timestamp,
        git_branch: None,
        worktree: None,
        recap: None,
        interactive: non_empty(&header["callingSessionId"]).is_none(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    fn write(path: &Path, records: &[Value]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body: String = records.iter().map(|record| format!("{record}\n")).collect();
        std::fs::write(path, body).unwrap();
    }

    fn user(text: Value, at: &str) -> Value {
        serde_json::json!({"type": "message", "id": "m", "timestamp": at,
            "message": {"role": "user", "content": text}})
    }

    #[test]
    fn command_and_injected_context_prompts_are_not_previews() {
        let root = TempDir::new("droid-noise");
        write(
            &root.path().join("-work-app/noise.jsonl"),
            &[
                serde_json::json!({"type": "session_start", "id": "noise", "cwd": "/work/app"}),
                user(serde_json::json!("/model"), "2026-12-18T09:00:00Z"),
                user(
                    serde_json::json!([
                        {"type": "text", "text": "<system-reminder>ctx</system-reminder>"},
                        {"type": "text", "text": "real ask"}
                    ]),
                    "2026-12-18T09:01:00Z",
                ),
                user(
                    serde_json::json!("[Request interrupted by user]"),
                    "2026-12-18T09:02:00Z",
                ),
            ],
        );
        let sessions = scan_from(root.path()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].summaries, ["real ask"]);
    }

    #[test]
    fn nested_and_flat_layouts_with_subagents_and_last_cwd() {
        let root = TempDir::new("droid");
        let nested = root
            .path()
            .join("-work-app/0c9e1a52-0000-4000-8000-000000000001.jsonl");
        write(
            &nested,
            &[
                serde_json::json!({"type": "session_start", "id": "0c9e1a52-0000-4000-8000-000000000001",
                    "title": "Speed up CI", "cwd": "/work/app", "lastCwd": "/work/app/ci"}),
                user(
                    serde_json::json!([{"type": "text", "text": "make CI faster"},
                                         {"type": "image", "data": "x"}]),
                    "2026-12-18T09:00:00Z",
                ),
                serde_json::json!({"type": "message", "id": "a", "timestamp": "2026-12-18T09:12:44.000Z",
                    "message": {"role": "assistant", "content": [{"type": "text", "text": "ok"}]}}),
            ],
        );
        std::fs::write(
            nested.with_file_name("0c9e1a52-0000-4000-8000-000000000001.settings.json"),
            b"{}",
        )
        .unwrap();
        write(
            &root.path().join("legacy-flat.jsonl"),
            &[
                serde_json::json!({"type": "session_start", "id": "legacy-flat", "cwd": "/work/old",
                    "callingSessionId": "0c9e1a52-0000-4000-8000-000000000001"}),
                user(
                    serde_json::json!("plain string prompt"),
                    "2026-12-18T08:00:00Z",
                ),
            ],
        );
        write(
            &root.path().join("no-header.jsonl"),
            &[user(serde_json::json!("x"), "2026-12-18T08:00:00Z")],
        );
        std::fs::write(root.path().join("garbage.jsonl"), b"not json at all\n").unwrap();
        let sessions = scan_from(root.path()).unwrap();
        assert_eq!(sessions.len(), 2);
        let main = sessions
            .iter()
            .find(|s| s.session_id == "0c9e1a52-0000-4000-8000-000000000001")
            .unwrap();
        assert!(main.interactive);
        assert_eq!(main.project_path, "/work/app/ci");
        assert_eq!(main.summaries, ["Speed up CI", "make CI faster"]);
        assert_eq!(main.timestamp, 1_797_585_164_000);
        let legacy = sessions
            .iter()
            .find(|s| s.session_id == "legacy-flat")
            .unwrap();
        assert!(!legacy.interactive);
        assert_eq!(legacy.summaries, ["plain string prompt"]);
    }

    #[test]
    fn torn_multibyte_tail_of_a_small_log_does_not_fail_the_scan() {
        let root = TempDir::new("droid-torn");
        let path = root.path().join("-work-app/torn.jsonl");
        write(
            &path,
            &[
                serde_json::json!({"type": "session_start", "id": "torn", "cwd": "/work/app"}),
                user(serde_json::json!("한글 prompt"), "2026-12-18T09:00:00Z"),
            ],
        );
        // Droid is mid-append: the last record stops inside a 3-byte char.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        std::io::Write::write_all(&mut file, b"{\"type\":\"message\",\"x\":\"\xed\x95").unwrap();
        drop(file);
        let sessions = scan_from(root.path()).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].summaries, ["한글 prompt"]);
    }

    #[test]
    fn missing_root_is_empty() {
        let root = TempDir::new("droid-missing");
        assert!(scan_from(&root.path().join("sessions")).unwrap().is_empty());
    }
}
