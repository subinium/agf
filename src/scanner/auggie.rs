//! Augment Auggie CLI (`auggie`, 1.x). Built on pi, with pi's session format:
//! `<agentDir>/sessions-v2/--<encoded-cwd>--/<uuid>.jsonl`, plus sibling
//! `<uuid>.files/` folders that are never descended into. Subagents live in
//! memory only. Legacy 0.x `sessions/<id>.json` files are imported by 1.x
//! under new ids, so they are skipped to avoid duplicates.

use std::path::Path;

use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::for_each_bounded_line;
use super::store_util::preview;

const MAX_TITLE_SCAN_BYTES: usize = 512 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_from(&crate::config::auggie_sessions_dir()?)
}

pub(crate) fn scan_from(root: &Path) -> Result<Vec<Session>, AgfError> {
    // Depth 2 = `--<cwd>--/<id>.jsonl`; `<id>.files/` content sits deeper.
    // The title comes from the transcript that was scanned, never from a
    // path rebuilt from the header's `id`/`cwd`, which the file controls.
    super::pi::scan_from_with(root, Agent::Auggie, Some(2), |path, session| {
        if let Some(title) = session_title(path)
            && !session.summaries.contains(&title)
        {
            session.summaries.insert(0, title);
        }
    })
}

/// Latest `session_info.name` (the title Auggie shows in its picker).
fn session_title(path: &Path) -> Option<String> {
    let mut title = None;
    for_each_bounded_line(path, MAX_TITLE_SCAN_BYTES, MAX_LINE_BYTES, |line| {
        if !line.windows(12).any(|window| window == b"session_info") {
            return;
        }
        if let Ok(entry) = serde_json::from_slice::<Value>(line)
            && entry.get("type").and_then(Value::as_str) == Some("session_info")
            && let Some(name) = entry.get("name").and_then(Value::as_str).and_then(preview)
        {
            title = Some(name);
        }
    });
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;

    const ID: &str = "019e14f4-c9a5-76dc-b7b6-0613e602a620";

    /// Auggie's cwd folder name: strip one leading separator, then map `/`,
    /// `\` and `:` to `-`, wrapped in `--`.
    fn encode_cwd(cwd: &str) -> String {
        let trimmed = cwd
            .strip_prefix('/')
            .or_else(|| cwd.strip_prefix('\\'))
            .unwrap_or(cwd);
        format!("--{}--", trimmed.replace(['/', '\\', ':'], "-"))
    }

    fn write_session(path: &Path, id: &str, cwd: &str, title: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            path,
            format!(
                "{}\n{}\n{}\n",
                serde_json::json!({"type":"session","version":3,"id":id,
                    "timestamp":"2026-12-18T09:00:00Z","cwd":cwd}),
                serde_json::json!({"type":"message","message":{"role":"user",
                    "content":[{"type":"text","text":"a prompt"}]}}),
                serde_json::json!({"type":"session_info","name":title}),
            ),
        )
        .unwrap();
    }

    #[test]
    fn title_is_read_from_the_scanned_transcript_not_a_path_built_from_its_header() {
        let root = TempDir::new("auggie-title-path");
        let sessions_dir = root.path().join("sessions-v2");
        // An absolute header `id` must not make the lookup read a file
        // outside the store (`Path::join` would replace the whole path).
        let outside = root.path().join("outside");
        write_session(
            &outside.with_extension("jsonl"),
            "unrelated",
            "/elsewhere",
            "Read from outside the store",
        );
        write_session(
            &sessions_dir.join("--work-app--/absolute.jsonl"),
            outside.to_str().unwrap(),
            "/work/app",
            "Own title",
        );
        // A header cwd that does not match the folder keeps its title.
        write_session(
            &sessions_dir
                .join("--work-moved--")
                .join(format!("{ID}.jsonl")),
            ID,
            "/work/app",
            "Moved title",
        );
        let sessions = scan_from(&sessions_dir).unwrap();
        assert_eq!(sessions.len(), 2);
        let summaries = |id: &str| {
            sessions
                .iter()
                .find(|session| session.session_id == id)
                .unwrap()
                .summaries
                .clone()
        };
        assert_eq!(
            summaries(outside.to_str().unwrap()),
            ["Own title", "a prompt"]
        );
        assert_eq!(summaries(ID), ["Moved title", "a prompt"]);
    }

    #[test]
    fn pi_format_sessions_get_titles_and_skip_files_folders_and_legacy() {
        let root = TempDir::new("auggie");
        let cwd = "/work/my:app";
        let dir = root.path().join(encode_cwd(cwd));
        assert_eq!(dir.file_name().unwrap(), "--work-my-app--");
        std::fs::create_dir_all(dir.join(format!("{ID}.files/nested"))).unwrap();
        std::fs::write(
            dir.join(format!("{ID}.jsonl")),
            format!(
                "{}\n{}\nnot json\n{}\n{}\n",
                serde_json::json!({"type":"session","version":3,"id":ID,
                    "timestamp":"2026-12-18T09:00:00Z","cwd":cwd}),
                serde_json::json!({"type":"message","message":{"role":"user",
                    "content":[{"type":"text","text":"wire the tests"}]}}),
                serde_json::json!({"type":"session_info","name":"Old title"}),
                serde_json::json!({"type":"session_info","name":"Test wiring"}),
            ),
        )
        .unwrap();
        // A pi-shaped file inside `<id>.files/` is an attachment, not a session.
        std::fs::write(
            dir.join(format!("{ID}.files/nested/inner.jsonl")),
            format!(
                "{}\n",
                serde_json::json!({"type":"session","id":"inner","cwd":cwd})
            ),
        )
        .unwrap();
        let sessions = scan_from(root.path()).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.agent, Agent::Auggie);
        assert_eq!(session.session_id, ID);
        assert_eq!(session.project_path, cwd);
        assert_eq!(session.summaries, ["Test wiring", "wire the tests"]);
        assert!(session.interactive);
        assert!(session.timestamp >= 1_797_584_400_000, "header or mtime");
    }

    #[test]
    fn windows_paths_encode_like_auggie() {
        assert_eq!(encode_cwd("C:\\Users\\me\\app"), "--C--Users-me-app--");
        assert_eq!(encode_cwd("\\\\server\\share"), "---server-share--");
    }

    #[test]
    fn missing_root_is_empty() {
        let root = TempDir::new("auggie-missing");
        assert!(
            scan_from(&root.path().join("sessions-v2"))
                .unwrap()
                .is_empty()
        );
    }
}
