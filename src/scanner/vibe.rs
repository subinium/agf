//! Mistral Vibe (`vibe`, 3.x): one folder per session under
//! `<save_dir>/unified/<session_id>/`, where `save_dir` defaults to
//! `$VIBE_HOME/logs/session`. Only `meta.json` is read; the transcript store
//! beside it is versioned and compressed.
//!
//! `meta.json`: `session_id`, `parent_session_id` (subagent), `start_time` /
//! `end_time` (ISO-8601; `end_time` is last activity),
//! `environment.working_directory`, `origin_directory`, `title`,
//! `first_prompt_preview`, `git_branch`, `archived_at`, and
//! `import_provenance` on sessions Vibe imported from Claude Code. Legacy
//! 2.x `session_<ts>_<id8>/` folders are skipped: resuming one in 3.x copies
//! it into a new unified session, so listing both would show it twice.

use std::path::Path;

use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::project_name_from_path;
use super::store_util::{
    file_mtime_ms, json_time_ms, push_preview, push_prompt_previews, read_json_bounded,
};

const MAX_META_BYTES: u64 = 1024 * 1024;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_from(&crate::config::vibe_session_dir()?)
}

pub(crate) fn scan_from(save_dir: &Path) -> Result<Vec<Session>, AgfError> {
    let unified = save_dir.join("unified");
    if !unified.try_exists()? {
        return Ok(Vec::new());
    }
    let mut sessions = Vec::new();
    for entry in std::fs::read_dir(&unified)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let meta_path = entry.path().join("meta.json");
        let Some(meta) = read_json_bounded(&meta_path, MAX_META_BYTES)? else {
            continue;
        };
        if let Some(session) = parse_meta(&meta, &meta_path, entry.file_name().to_str()) {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

fn text(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn parse_meta(meta: &Value, path: &Path, folder: Option<&str>) -> Option<Session> {
    let id = text(&meta["session_id"])?;
    // The folder is the session's identity; a mismatching copy is not it.
    if folder.is_some_and(|folder| folder != id) {
        return None;
    }
    // Copies of Claude Code sessions; agf lists the originals.
    if meta.get("import_provenance").is_some_and(Value::is_object) {
        return None;
    }
    let cwd = text(&meta["environment"]["working_directory"])
        .or_else(|| text(&meta["origin_directory"]))
        .unwrap_or_default()
        .to_string();
    let timestamp = json_time_ms(&meta["end_time"])
        .or_else(|| json_time_ms(&meta["start_time"]))
        .or_else(|| file_mtime_ms(path))
        .unwrap_or(0);
    let mut summaries = Vec::new();
    push_preview(&mut summaries, text(&meta["title"]));
    push_prompt_previews(&mut summaries, [text(&meta["first_prompt_preview"])]);
    let subagent = text(&meta["parent_session_id"]).is_some();
    let archived = meta
        .get("archived_at")
        .is_some_and(|value| !value.is_null());
    Some(Session {
        agent: Agent::Vibe,
        session_id: id.to_string(),
        project_name: project_name_from_path(&cwd),
        project_path: cwd,
        summaries,
        timestamp,
        git_branch: text(&meta["git_branch"]).map(str::to_string),
        worktree: None,
        recap: None,
        interactive: !subagent && !archived,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    fn write_meta(save_dir: &Path, folder: &str, meta: Value) {
        let dir = save_dir.join("unified").join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("meta.json"), meta.to_string()).unwrap();
    }

    #[test]
    fn command_first_prompt_only_labels_an_untitled_session() {
        let save = TempDir::new("vibe-noise");
        for (id, title) in [("titled", Some("Fix parser")), ("untitled", None)] {
            write_meta(
                save.path(),
                id,
                serde_json::json!({"session_id": id, "parent_session_id": null,
                    "start_time": "2026-12-18T09:00:00+00:00",
                    "environment": {"working_directory": "/work/vibe"},
                    "title": title, "first_prompt_preview": "/compact"}),
            );
        }
        let sessions = scan_from(save.path()).unwrap();
        let summaries = |id: &str| {
            sessions
                .iter()
                .find(|s| s.session_id == id)
                .unwrap()
                .summaries
                .clone()
        };
        assert_eq!(summaries("titled"), ["Fix parser"]);
        assert_eq!(summaries("untitled"), ["/compact"]);
    }

    #[test]
    fn unified_sessions_classify_subagents_archives_and_imports() {
        let save = TempDir::new("vibe");
        let root = "3f2a9c1b-df78-472d-b173-23012c8b26af";
        write_meta(
            save.path(),
            root,
            serde_json::json!({"session_id": root, "parent_session_id": null,
                "start_time": "2026-12-18T09:00:00+00:00", "end_time": "2026-12-18T09:12:44+00:00",
                "environment": {"working_directory": "/work/vibe/sub"}, "origin_directory": "/work/vibe",
                "title": "Fix flaky parser test", "first_prompt_preview": "the parser test flakes",
                "git_branch": "main", "archived_at": null, "unknown_future_field": {"x": 1}}),
        );
        write_meta(
            save.path(),
            "child-1",
            serde_json::json!({"session_id": "child-1", "parent_session_id": root,
                "start_time": "2026-12-18T09:05:00Z", "end_time": null,
                "environment": {"working_directory": "/work/vibe"}}),
        );
        write_meta(
            save.path(),
            "archived-1",
            serde_json::json!({"session_id": "archived-1", "start_time": "2026-12-18T08:00:00Z",
                "end_time": "2026-12-18T08:30:00Z", "archived_at": "2026-12-18T10:00:00Z",
                "environment": {"working_directory": "/work/old"}}),
        );
        write_meta(
            save.path(),
            "started-1",
            serde_json::json!({"session_id": "started-1", "started_by_session_id": root,
                "start_time": "2026-12-18T08:00:00Z", "end_time": "2026-12-18T08:00:01Z",
                "environment": {"working_directory": "/work/vibe"}}),
        );
        write_meta(
            save.path(),
            "imported-1",
            serde_json::json!({"session_id": "imported-1", "start_time": "2026-12-18T08:00:00Z",
                "end_time": null, "environment": {"working_directory": "/work/vibe"},
                "import_provenance": {"source": {"kind": "claude"}, "history_sha256": "x"}}),
        );
        write_meta(
            save.path(),
            "mismatch",
            serde_json::json!({"session_id": "other"}),
        );
        let broken = save.path().join("unified/broken");
        std::fs::create_dir_all(&broken).unwrap();
        std::fs::write(broken.join("meta.json"), b"{not json").unwrap();
        // Legacy 2.x layout is ignored.
        let legacy = save.path().join("session_20250101_120000_3f2a9c1b");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("meta.json"), br#"{"session_id":"legacy"}"#).unwrap();

        let sessions = scan_from(save.path()).unwrap();
        let find = |id: &str| sessions.iter().find(|s| s.session_id == id);
        assert_eq!(sessions.len(), 4);
        let main = find(root).unwrap();
        assert!(main.interactive);
        assert_eq!(main.project_path, "/work/vibe/sub");
        assert_eq!(main.timestamp, 1_797_585_164_000);
        assert_eq!(
            main.summaries,
            ["Fix flaky parser test", "the parser test flakes"]
        );
        assert_eq!(main.git_branch.as_deref(), Some("main"));
        let child = find("child-1").unwrap();
        assert!(!child.interactive);
        assert_eq!(child.timestamp, 1_797_584_700_000, "start_time fallback");
        assert!(!find("archived-1").unwrap().interactive);
        assert!(
            find("started-1").unwrap().interactive,
            "separate root, kept"
        );
        assert!(find("imported-1").is_none());
        assert!(find("legacy").is_none());
    }

    #[test]
    fn missing_store_is_empty() {
        let save = TempDir::new("vibe-missing");
        assert!(scan_from(save.path()).unwrap().is_empty());
    }
}
