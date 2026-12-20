//! Standalone Rovo CLI keeps a directory per session UUID. Read the small
//! metadata file for the workspace and title. The conversation snapshot can
//! be large and private, so only stat it to establish presence and activity.

use std::fs;
use std::io;
use std::path::Path;

use crate::error::AgfError;
use crate::model::{Agent, Session};

use super::store_util::{push_preview, read_json_bounded};
use super::{is_valid_uuid, project_name_from_path};

const MAX_META_BYTES: u64 = 256 * 1024;

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_from(&crate::config::rovo_sessions_dir()?)
}

fn scan_from(root: &Path) -> Result<Vec<Session>, AgfError> {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut sessions = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| is_valid_uuid(id)) else {
            continue;
        };
        if entry.file_type()?.is_dir()
            && let Some(session) = read_session(&entry.path(), id)?
        {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

// Skip partial stores, links and special files. Other I/O errors must
// reach the cache so a failed scan cannot replace the previous results.
fn regular_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.is_file().then_some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn read_session(dir: &Path, id: &str) -> io::Result<Option<Session>> {
    let Some(context) = regular_file(&dir.join("session_context.json"))? else {
        return Ok(None);
    };
    let metadata = dir.join("metadata.json");
    if context.len() == 0 || regular_file(&metadata)?.is_none() {
        return Ok(None);
    }
    let Some(meta) = read_json_bounded(&metadata, MAX_META_BYTES)? else {
        return Ok(None);
    };
    let Some(workspace) = meta["workspace_path"].as_str() else {
        return Ok(None);
    };
    if !Path::new(workspace).is_absolute() || workspace.chars().any(char::is_control) {
        return Ok(None);
    }

    let mut summaries = Vec::new();
    if let Some(title) = meta["title"].as_str() {
        push_preview(&mut summaries, Some(&crate::text::sanitize_terminal(title)));
    }
    let activity = context
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Ok(Some(Session {
        agent: Agent::Rovo,
        session_id: id.to_string(),
        project_name: project_name_from_path(workspace),
        project_path: workspace.to_string(),
        summaries,
        timestamp: i64::try_from(activity.as_millis()).unwrap_or(i64::MAX),
        git_branch: None,
        worktree: None,
        recap: None,
        interactive: true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::store_util::test_support::TempDir;
    use serde_json::json;

    const ID: &str = "4d916254-3f13-498f-8b5f-a26226bab82e";

    fn fixture(root: &Path, name: &str) -> std::path::PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        let meta = json!({"workspace_path": root.join("project"), "title": "A\n\u{1b}title"});
        fs::write(dir.join("metadata.json"), meta.to_string()).unwrap();
        fs::write(dir.join("session_context.json"), b"opaque snapshot").unwrap();
        dir
    }

    #[test]
    fn uses_the_folder_id_and_snapshot_mtime_without_parsing_the_transcript() {
        let root = TempDir::new("rovo");
        let dir = fixture(root.path(), ID);
        let activity = std::time::Duration::from_secs(1_784_000_000);
        fs::File::options()
            .write(true)
            .open(dir.join("session_context.json"))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + activity)
            .unwrap();
        let sessions = scan_from(root.path()).unwrap();
        assert_eq!(sessions.len(), 1);
        let session = &sessions[0];
        assert_eq!(session.session_id, ID);
        assert_eq!(session.project_name, "project");
        assert_eq!(session.summaries, ["A title"]);
        assert_eq!(session.timestamp, 1_784_000_000_000);
    }

    #[test]
    fn skips_invalid_ids_incomplete_sessions_and_unusable_workspaces() {
        let root = TempDir::new("rovo-invalid");
        fixture(root.path(), "--restore");
        let dir = fixture(root.path(), ID);
        let meta = dir.join("metadata.json");
        let context = dir.join("session_context.json");
        fs::write(&context, "").unwrap();
        assert!(scan_from(root.path()).unwrap().is_empty());
        fs::write(&context, "snapshot").unwrap();
        for invalid in [
            "{".to_string(),
            "{}".to_string(),
            json!({"workspace_path": "relative"}).to_string(),
            json!({"workspace_path": root.path().join("bad\npath")}).to_string(),
            json!({"workspace_path": root.path(), "title": "a".repeat(MAX_META_BYTES as usize)})
                .to_string(),
        ] {
            fs::write(&meta, invalid).unwrap();
            assert!(scan_from(root.path()).unwrap().is_empty());
        }
        fs::remove_file(meta).unwrap();
        assert!(scan_from(root.path()).unwrap().is_empty());
        assert!(scan_from(&context).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn skips_linked_sessions_and_sidecars() {
        use std::os::unix::fs::symlink;

        let root = TempDir::new("rovo-links");
        let outside = fixture(root.path(), "outside");
        let dir = root.path().join(ID);
        symlink(&outside, &dir).unwrap();
        assert!(scan_from(root.path()).unwrap().is_empty());
        fs::remove_file(&dir).unwrap();
        fixture(root.path(), ID);
        for file in ["metadata.json", "session_context.json"] {
            fs::remove_file(dir.join(file)).unwrap();
            symlink(outside.join(file), dir.join(file)).unwrap();
            assert!(scan_from(root.path()).unwrap().is_empty());
            fs::remove_file(dir.join(file)).unwrap();
            fs::copy(outside.join(file), dir.join(file)).unwrap();
        }
    }
}
