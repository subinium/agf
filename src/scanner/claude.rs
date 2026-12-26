use std::collections::{HashMap, HashSet};
use std::fs;

use serde::Deserialize;
use serde_json::Value;

use crate::error::AgfError;
use crate::model::{Agent, Session};
use crate::scanner::prompt::{self, Prompt};
use crate::scanner::{collapse_whitespace, for_each_bounded_line_with_overflow, read_head_tail};

/// Per-file I/O cap for `scan_session_metadata`. Files larger than the sum
/// fall back to head + tail reads; smaller files are read in full. Sized so
/// that:
///   * `cwd` (logged once at session start, ~1 KB into the file) is always
///     in the head slice;
///   * `aiTitle` (emitted while the agent is forming project context, within
///     the first few hundred lines) fits in the head slice;
///   * the latest `away_summary` recap — appended last, so it sits at the very
///     end of the file — is captured by the tail slice.
///
/// `TAIL_BYTES` is deliberately small. `away_summary` lines are appended
/// chronologically and only the most recent one is displayed, so a few dozen KB
/// of tail reliably contains it. A larger tail mainly forces mid-size
/// transcripts (which fall under `head + tail` and are therefore read in FULL)
/// to be slurped end-to-end — the dominant cold-start scan cost on large
/// `~/.claude/projects` trees (tens of MB read for an off-by-default recap).
const HEAD_BYTES: u64 = 16 * 1024;
const TAIL_BYTES: u64 = 32 * 1024;
const HISTORY_LINE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SUMMARIES: usize = 10;
/// Upper bound on transcript reader threads.
const METADATA_WORKERS: usize = 8;
/// Substrings that must appear in a transcript line for it to hold an
/// `ai-title` or `away_summary` record; other lines are not parsed at all.
const AI_TITLE_MARKER: &str = "\"ai-title\"";
const AWAY_SUMMARY_MARKER: &str = "\"away_summary\"";
/// Every record carries `cwd`; only a worktree session's contains this.
const WORKTREE_MARKER: &str = "/.claude/worktrees/";

#[derive(Deserialize)]
struct ClaudeEntry {
    display: Option<String>,
    timestamp: Option<f64>,
    project: Option<String>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
}

struct SessionData {
    project: String,
    timestamp: f64,
    summaries: Vec<(f64, String)>, // (timestamp, display) pairs
    /// Newest slash command / shell escape, shown only when the session has
    /// no real prompt so the row is never blank.
    command: Option<(f64, String)>,
}

/// Metadata extracted from per-session JSONL files.
struct SessionMeta {
    worktree: Option<String>,
    recap: Option<String>, // most recent away_summary, optionally prefixed with aiTitle
}

/// Walk `~/.claude/projects/*/<sessionId>.jsonl` once and return the list of
/// `(session_id, path)` pairs for every per-session JSONL on disk.
///
/// Callers (orphan filtering + `scan_session_metadata`) share this so the
/// directory tree is only read once per scan.
fn list_session_files(
    claude_dir: &std::path::Path,
) -> Result<Vec<(String, std::path::PathBuf)>, AgfError> {
    let projects_dir = claude_dir.join("projects");

    if !projects_dir.exists() {
        return Ok(Vec::new());
    }
    let proj_entries = fs::read_dir(&projects_dir)?;

    let mut file_paths: Vec<(String, std::path::PathBuf)> = Vec::new();
    for proj_entry in proj_entries {
        let proj_entry = proj_entry?;
        let proj_path = proj_entry.path();
        if !proj_path.is_dir() {
            continue;
        }
        let session_files = fs::read_dir(&proj_path)?;
        for session_file in session_files {
            let session_file = session_file?;
            let file_path = session_file.path();
            if file_path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(session_id) = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.to_string())
            {
                file_paths.push((session_id, file_path));
            }
        }
    }

    Ok(file_paths)
}

/// Scan `~/.claude/projects/*/<sessionId>.jsonl` to detect worktree sessions
/// and extract recap (away_summary / aiTitle) metadata.
///
/// `cwd` in the per-session JSONL is the actual working directory, which for
/// worktree sessions looks like `<project>/.claude/worktrees/<name>`.
fn scan_session_metadata(
    file_paths: Vec<(String, std::path::PathBuf)>,
) -> Result<HashMap<String, SessionMeta>, AgfError> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Reading thousands of transcripts is I/O-latency bound, so a few
    // workers pull files from a shared index (big transcripts cannot pile up
    // on one worker). Plain scoped threads replace a rayon pool that was the
    // only rayon use in the binary.
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .clamp(1, METADATA_WORKERS)
        .min(file_paths.len().max(1));
    let next = AtomicUsize::new(0);
    let results: Vec<std::io::Result<Vec<(String, SessionMeta)>>> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                scope.spawn(|| {
                    let mut found = Vec::new();
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some((session_id, file_path)) = file_paths.get(index) else {
                            return Ok(found);
                        };
                        if let Some(meta) = read_session_meta(file_path)? {
                            found.push((session_id.clone(), meta));
                        }
                    }
                })
            })
            .collect();
        handles
            .into_iter()
            // Re-raise a reader panic as rayon did; `scan_all` isolates it.
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
            })
            .collect()
    });
    let mut metadata = HashMap::new();
    for result in results {
        metadata.extend(result?);
    }
    Ok(metadata)
}

/// Worktree and recap metadata of one transcript; `None` when it has neither.
fn read_session_meta(file_path: &std::path::Path) -> std::io::Result<Option<SessionMeta>> {
    let ht = read_head_tail(file_path, HEAD_BYTES, TAIL_BYTES)
        .ok_or_else(|| std::io::Error::other(format!("could not read {}", file_path.display())))?;

    let mut worktree: Option<String> = None;
    let mut ai_title: Option<String> = None;

    // Head slice: scan for worktree (cwd) + aiTitle. First-match
    // semantics for both, matching the pre-cap behavior.
    for line in ht.head.lines() {
        if worktree.is_some() && ai_title.is_some() {
            break;
        }
        // Most lines are large assistant/tool records. Parse only
        // lines that can carry a field read here.
        let wanted = (worktree.is_none() && line.contains(WORKTREE_MARKER))
            || line.contains(AI_TITLE_MARKER);
        if !wanted {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        extract_worktree(&val, &mut worktree);
        extract_ai_title(&val, &mut ai_title);
    }

    // Tail slice: scan for the latest away_summary. For small files
    // (`!truncated`) the head already contains every line, so skip
    // the redundant tail pass.
    let mut latest_recap: Option<String> = None;
    let mut latest_recap_ts: Option<String> = None;
    let scan_tail = if ht.truncated { &ht.tail } else { &ht.head };
    for line in scan_tail.lines() {
        if !line.contains(AI_TITLE_MARKER) && !line.contains(AWAY_SUMMARY_MARKER) {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        // Late aiTitle wins on small files; tail-late aiTitle on
        // truncated files is rare but harmless to capture.
        extract_ai_title(&val, &mut ai_title);
        extract_recap(&val, &mut latest_recap, &mut latest_recap_ts);
    }

    // Build recap: prepend "recap: " and optionally aiTitle
    let recap = match (ai_title, latest_recap) {
        (Some(title), Some(summary)) => Some(format!("recap: {title} — {summary}")),
        (None, Some(summary)) => Some(format!("recap: {summary}")),
        (Some(title), None) => Some(title),
        (None, None) => None,
    };

    if worktree.is_some() || recap.is_some() {
        Ok(Some(SessionMeta { worktree, recap }))
    } else {
        Ok(None)
    }
}

fn extract_worktree(val: &Value, worktree: &mut Option<String>) {
    if worktree.is_some() {
        return;
    }
    if let Some(cwd) = val.get("cwd").and_then(|c| c.as_str())
        && let Some((_, wt)) = cwd.split_once(WORKTREE_MARKER)
        && !wt.is_empty()
    {
        *worktree = Some(wt.to_string());
    }
}

fn extract_ai_title(val: &Value, ai_title: &mut Option<String>) {
    if val.get("type").and_then(|t| t.as_str()) == Some("ai-title")
        && let Some(title) = val.get("aiTitle").and_then(|t| t.as_str())
    {
        *ai_title = Some(title.to_string());
    }
}

fn extract_recap(
    val: &Value,
    latest_recap: &mut Option<String>,
    latest_recap_ts: &mut Option<String>,
) {
    if val.get("type").and_then(|t| t.as_str()) != Some("system")
        || val.get("subtype").and_then(|t| t.as_str()) != Some("away_summary")
    {
        return;
    }
    let ts = val
        .get("timestamp")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    // Lexicographic comparison of RFC3339 timestamps with a fixed format
    // (e.g. `2026-04-21T12:34:56.789Z`) is monotonic, so string order ==
    // chronological order.
    if latest_recap_ts
        .as_deref()
        .is_none_or(|prev| ts.as_str() > prev)
        && let Some(content) = val.get("content").and_then(|c| c.as_str())
    {
        // Strip the "(disable recaps in /config)" suffix
        let clean = content
            .trim_end_matches("(disable recaps in /config)")
            .trim();
        *latest_recap = Some(clean.to_string());
        *latest_recap_ts = Some(ts);
    }
}

/// Read the current git branch from the project root's `.git/HEAD`.
/// Returns `None` if the directory is not a git repo or is in detached HEAD state.
fn read_git_branch(project_path: &str) -> Option<String> {
    let head_path = std::path::Path::new(project_path).join(".git").join("HEAD");
    // `.git/HEAD` is a small (~30 byte) plain text file; a direct read is
    // fast enough that the earlier thread+channel 100 ms timeout was
    // unnecessary paranoia.
    let content = fs::read_to_string(&head_path).ok()?;
    let branch = content.trim().strip_prefix("ref: refs/heads/")?.to_string();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

/// Replace the cached branch of every Claude row with the branch its project
/// is on now, reading each project's `.git/HEAD` once.
///
/// Waits at most `limit` in total: a project on an unresponsive mount must
/// not hold up a launch, and rows not reached in time keep the cached branch.
pub(crate) fn refresh_branches(sessions: &mut [Session], limit: std::time::Duration) {
    let projects: HashSet<String> = sessions
        .iter()
        .filter(|session| session.agent == Agent::ClaudeCode)
        .map(|session| session.project_path.clone())
        .collect();
    if projects.is_empty() {
        return;
    }
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for project in projects {
            let branch = read_git_branch(&project);
            if sender.send((project, branch)).is_err() {
                return;
            }
        }
    });
    let deadline = std::time::Instant::now() + limit;
    let mut branches = HashMap::new();
    while let Ok((project, branch)) =
        receiver.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
    {
        branches.insert(project, branch);
    }
    for session in sessions {
        if session.agent == Agent::ClaudeCode
            && let Some(branch) = branches.get(&session.project_path)
        {
            session.git_branch.clone_from(branch);
        }
    }
}

pub fn scan() -> Result<Vec<Session>, AgfError> {
    scan_from(&crate::config::claude_dir()?)
}

fn scan_from(claude_dir: &std::path::Path) -> Result<Vec<Session>, AgfError> {
    let path = claude_dir.join("history.jsonl");
    if !path.exists() {
        return Ok(Vec::new());
    }

    let session_files = list_session_files(claude_dir)?;
    let existing_ids: HashSet<String> = session_files.iter().map(|(id, _)| id.clone()).collect();
    let session_meta = scan_session_metadata(session_files)?;
    let mut branch_cache: HashMap<String, Option<String>> = HashMap::new();
    let mut sessions_map: HashMap<String, SessionData> = HashMap::new();

    let completed = for_each_bounded_line_with_overflow(
        &path,
        usize::MAX,
        HISTORY_LINE_BYTES,
        |line, tail, oversized| {
            if line.iter().all(u8::is_ascii_whitespace) {
                return;
            }
            let entry: ClaudeEntry = if oversized {
                ClaudeEntry {
                    display: Some("(large prompt)".to_string()),
                    timestamp: json_number_from_fragment(tail, "timestamp"),
                    project: json_string_from_fragment(tail, "project"),
                    session_id: json_string_from_fragment(tail, "sessionId"),
                }
            } else {
                match serde_json::from_slice(line) {
                    Ok(entry) => entry,
                    Err(_) => return,
                }
            };
            let session_id = match &entry.session_id {
                Some(id) if !id.is_empty() => id.clone(),
                _ => return,
            };
            if !existing_ids.contains(&session_id) {
                // Orphans (no per-session JSONL under ~/.claude/projects/) are
                // dropped by the final filter anyway; skip early so unbounded
                // history.jsonl growth (#27) doesn't accumulate dead SessionData
                // and summary tuples for the whole scan. Mirrors the
                // codex::read_history_summaries pre-filter from v0.11.4.
                return;
            }
            let ts = entry.timestamp.unwrap_or(0.0);

            let data = sessions_map
                .entry(session_id)
                .or_insert_with(|| SessionData {
                    project: entry.project.clone().unwrap_or_default(),
                    timestamp: ts,
                    summaries: Vec::new(),
                    command: None,
                });

            // Keep the latest timestamp and project
            if ts >= data.timestamp {
                data.timestamp = ts;
                if let Some(ref proj) = entry.project {
                    data.project = proj.clone();
                }
            }

            // Slash commands (`/exit`, `/model`) and injected wrappers are not
            // prompts: they would otherwise become the newest summary.
            match entry.display.as_deref().and_then(prompt::classify) {
                None => {}
                Some(Prompt::Command(command)) => {
                    if data
                        .command
                        .as_ref()
                        .is_none_or(|(newest, _)| ts >= *newest)
                    {
                        data.command = Some((ts, collapse_whitespace(&command)));
                    }
                }
                Some(Prompt::Real(display)) => {
                    // Collapse multi-line content (e.g. pasted text) into a single line.
                    let display = collapse_whitespace(&display);
                    if data.summaries.len() < MAX_SUMMARIES {
                        data.summaries.push((ts, display));
                    } else if let Some((oldest_index, _)) =
                        data.summaries.iter().enumerate().min_by(|(_, a), (_, b)| {
                            a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal)
                        })
                        && ts > data.summaries[oldest_index].0
                    {
                        data.summaries[oldest_index] = (ts, display);
                    }
                }
            }
        },
    );
    if !completed {
        return Err(std::io::Error::other(format!("could not read {}", path.display())).into());
    }

    let mut sessions: Vec<Session> = sessions_map
        .into_iter()
        .filter_map(|(session_id, mut data)| {
            if data.project.is_empty() {
                return None;
            }
            // history.jsonl logs `sessionId` on session start, but the actual
            // transcript file is created lazily by `claude --resume` and may
            // be deleted by the user later. `claude --resume <id>` errors out
            // with "No conversation found" for these orphans, so drop them
            // from the listing rather than offering a dead resume target.
            if !existing_ids.contains(&session_id) {
                return None;
            }

            // project in history.jsonl is always the real project root.
            let project_path = data.project.clone();
            let project_name = std::path::Path::new(&project_path)
                .file_name()?
                .to_str()?
                .to_string();
            let timestamp = data.timestamp as i64;

            // Worktree: detected from per-session JSONL cwd field.
            // Branch: live current branch from .git/HEAD of the project root.
            //   - For worktree sessions this shows the root project's branch (e.g. "main"),
            //     which is displayed in the detail view alongside the worktree name.
            //   - For regular sessions this shows the project's current branch.
            let meta = session_meta.get(&session_id);
            let worktree = meta.and_then(|m| m.worktree.clone());
            let git_branch = branch_cache
                .entry(project_path.clone())
                .or_insert_with(|| read_git_branch(&project_path))
                .clone();

            // Sort summaries newest-first
            data.summaries
                .sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            let mut summaries: Vec<String> = data.summaries.into_iter().map(|(_, s)| s).collect();
            if summaries.is_empty() {
                summaries.extend(data.command.map(|(_, command)| command));
            }

            let recap = meta.and_then(|m| m.recap.clone());

            Some(Session {
                agent: Agent::ClaudeCode,
                session_id,
                project_name,
                project_path,
                summaries,
                timestamp,
                git_branch,
                worktree,
                recap,
                interactive: true,
            })
        })
        .collect();

    sessions.sort_by_key(|s| std::cmp::Reverse(s.timestamp));
    Ok(sessions)
}

fn json_string_from_fragment(fragment: &[u8], field: &str) -> Option<String> {
    let text = std::str::from_utf8(fragment).ok()?;
    let key = format!("\"{field}\"");
    // The authoritative envelope follows display/pasted payload fields. A
    // pasted string can itself contain key-looking text, so the last
    // occurrence is the one Claude wrote at the top level.
    let after_key = text.rfind(&key)? + key.len();
    let rest = text
        .get(after_key..)?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let encoded = rest.strip_prefix('"')?;
    let mut escaped = false;
    for (index, ch) in encoded.char_indices() {
        if escaped {
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return serde_json::from_str::<String>(&rest[..index + 2]).ok();
        }
    }
    None
}

fn json_number_from_fragment(fragment: &[u8], field: &str) -> Option<f64> {
    let text = std::str::from_utf8(fragment).ok()?;
    let key = format!("\"{field}\"");
    let after_key = text.rfind(&key)? + key.len();
    let rest = text
        .get(after_key..)?
        .trim_start()
        .strip_prefix(':')?
        .trim_start();
    let len = rest
        .bytes()
        .take_while(|byte| {
            byte.is_ascii_digit() || matches!(byte, b'+' | b'-' | b'.' | b'e' | b'E')
        })
        .count();
    rest.get(..len)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_claude_dir(_name: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "agf-claude-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        fs::create_dir_all(dir.join("projects")).unwrap();
        dir
    }

    fn touch_session(claude_dir: &std::path::Path, project: &str, session_id: &str) {
        let proj = claude_dir.join("projects").join(project);
        fs::create_dir_all(&proj).unwrap();
        let path = proj.join(format!("{session_id}.jsonl"));
        let mut f = fs::File::create(&path).unwrap();
        f.write_all(b"{}\n").unwrap();
    }

    #[test]
    fn refresh_branches_follows_checkouts_of_claude_projects_only() {
        let root = make_claude_dir("branches");
        let project = root.join("repo");
        fs::create_dir_all(project.join(".git")).unwrap();
        fs::write(project.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        let row = |agent, path: &std::path::Path| Session {
            agent,
            session_id: "s".into(),
            project_name: "repo".into(),
            project_path: path.to_string_lossy().into_owned(),
            summaries: Vec::new(),
            timestamp: 1,
            git_branch: Some("main".into()),
            worktree: None,
            recap: None,
            interactive: true,
        };
        let mut sessions = vec![
            row(Agent::ClaudeCode, &project),
            row(Agent::ClaudeCode, &root.join("deleted")),
            // Codex records the branch of the session itself.
            row(Agent::Codex, &project),
        ];
        refresh_branches(&mut sessions, std::time::Duration::from_secs(30));
        let branches: Vec<_> = sessions.iter().map(|s| s.git_branch.as_deref()).collect();
        assert_eq!(branches, [Some("feature/x"), None, Some("main")]);
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn list_session_files_collects_jsonl_session_ids() {
        let claude_dir = make_claude_dir("agf-test-list-sessions");
        touch_session(&claude_dir, "-home-foo", "aaa-111");
        touch_session(&claude_dir, "-home-foo", "bbb-222");
        touch_session(&claude_dir, "-home-bar", "ccc-333");
        // Non-jsonl sibling must be ignored.
        fs::write(claude_dir.join("projects/-home-foo/notes.txt"), "x").unwrap();

        let ids: HashSet<String> = list_session_files(&claude_dir)
            .unwrap()
            .into_iter()
            .map(|(id, _)| id)
            .collect();

        assert_eq!(
            ids,
            ["aaa-111", "bbb-222", "ccc-333"]
                .into_iter()
                .map(String::from)
                .collect()
        );
    }

    #[test]
    fn list_session_files_returns_empty_when_projects_missing() {
        let dir = make_claude_dir("no-projects");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(list_session_files(&dir).unwrap().is_empty());
    }

    #[test]
    fn scan_session_metadata_finds_worktree_in_head_and_latest_recap_in_tail() {
        // A transcript larger than HEAD_BYTES + TAIL_BYTES: `worktree` must come
        // from the head (cwd on line 1) and the latest `away_summary` recap from
        // the tail (recaps are appended last). This locks TAIL_BYTES — shrinking
        // it must never drop the recap, which always sits at the file's end.
        let claude_dir = make_claude_dir("agf-test-recap-tail");
        let proj = claude_dir.join("projects").join("-home-proj");
        fs::create_dir_all(&proj).unwrap();
        let sid = "recap-big-1";
        let path = proj.join(format!("{sid}.jsonl"));
        let mut f = fs::File::create(&path).unwrap();

        // Head: cwd inside a worktree.
        writeln!(
            f,
            r#"{{"type":"user","cwd":"/home/proj/.claude/worktrees/feature-x"}}"#
        )
        .unwrap();
        // Padding to push the file well past HEAD_BYTES + TAIL_BYTES.
        let filler = format!(r#"{{"type":"assistant","pad":"{}"}}"#, "x".repeat(2000));
        let target = (HEAD_BYTES + TAIL_BYTES) as usize + 100 * 1024;
        let mut written = 0usize;
        while written < target {
            writeln!(f, "{filler}").unwrap();
            written += filler.len() + 1;
        }
        // Tail: an older then a newer away_summary — the latest one must win.
        writeln!(
            f,
            r#"{{"type":"system","subtype":"away_summary","timestamp":"2026-05-01T00:00:00.000Z","content":"old recap"}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"type":"system","subtype":"away_summary","timestamp":"2026-05-02T00:00:00.000Z","content":"latest recap"}}"#
        )
        .unwrap();

        let meta = scan_session_metadata(vec![(sid.to_string(), path)]).unwrap();
        let m = meta
            .get(sid)
            .expect("metadata should be present for large file");
        assert_eq!(m.worktree.as_deref(), Some("feature-x"));
        assert_eq!(m.recap.as_deref(), Some("recap: latest recap"));

        let _ = fs::remove_dir_all(&claude_dir);
    }

    fn write_history(claude_dir: &std::path::Path, rows: &[(&str, &str, u64)]) {
        let mut f = fs::File::create(claude_dir.join("history.jsonl")).unwrap();
        for (sid, display, ts) in rows {
            let row = serde_json::json!({
                "display": display,
                "pastedContents": {},
                "project": "/tmp/agf-claude-fixture",
                "sessionId": sid,
                "timestamp": ts,
            });
            writeln!(f, "{row}").unwrap();
        }
    }

    #[test]
    fn slash_commands_never_become_the_summary_unless_nothing_else_exists() {
        let claude_dir = make_claude_dir("summary-noise");
        touch_session(&claude_dir, "-tmp-p", "mixed");
        touch_session(&claude_dir, "-tmp-p", "only-commands");
        touch_session(&claude_dir, "-tmp-p", "wrapped");
        write_history(
            &claude_dir,
            &[
                ("mixed", "first real prompt", 1),
                ("mixed", "/model", 2),
                ("mixed", "second\n  real prompt", 3),
                ("mixed", "/exit", 4),
                ("only-commands", "/clear", 5),
                ("only-commands", "/exit", 6),
                (
                    "wrapped",
                    "<command-name>/compact</command-name><command-args></command-args>",
                    7,
                ),
                ("wrapped", "[Request interrupted by user]", 8),
                (
                    "wrapped",
                    "<local-command-stdout>Bye!</local-command-stdout>",
                    9,
                ),
                (
                    "wrapped",
                    "Caveat: The messages below were generated by the user while running local commands. DO NOT respond.",
                    10,
                ),
            ],
        );

        let sessions: HashMap<String, Session> = scan_from(&claude_dir)
            .unwrap()
            .into_iter()
            .map(|s| (s.session_id.clone(), s))
            .collect();
        assert_eq!(
            sessions["mixed"].summaries,
            ["second real prompt", "first real prompt"]
        );
        // Commands only: keep the newest one so the row is not blank.
        assert_eq!(sessions["only-commands"].summaries, ["/exit"]);
        assert_eq!(sessions["wrapped"].summaries, ["/compact"]);
        let _ = fs::remove_dir_all(&claude_dir);
    }

    #[test]
    fn many_newer_commands_cannot_evict_older_real_prompts() {
        let claude_dir = make_claude_dir("summary-eviction");
        touch_session(&claude_dir, "-tmp-p", "sid");
        let mut rows = vec![("sid", "the only real prompt".to_string(), 1)];
        for ts in 2..(MAX_SUMMARIES as u64 + 20) {
            rows.push(("sid", "/clear".to_string(), ts));
        }
        let rows: Vec<(&str, &str, u64)> = rows
            .iter()
            .map(|(sid, d, ts)| (*sid, d.as_str(), *ts))
            .collect();
        write_history(&claude_dir, &rows);
        let sessions = scan_from(&claude_dir).unwrap();
        assert_eq!(sessions[0].summaries, ["the only real prompt"]);
        let _ = fs::remove_dir_all(&claude_dir);
    }

    #[test]
    fn oversized_history_tail_recovers_session_activity_envelope() {
        let tail = br#"\"project\":\"fake\",\"sessionId\":\"fake\",\"timestamp\":1","project":"/tmp/project","sessionId":"large-id","timestamp":1785542405000}"#;
        assert_eq!(
            json_string_from_fragment(tail, "project").as_deref(),
            Some("/tmp/project")
        );
        assert_eq!(
            json_string_from_fragment(tail, "sessionId").as_deref(),
            Some("large-id")
        );
        assert_eq!(
            json_number_from_fragment(tail, "timestamp"),
            Some(1_785_542_405_000.0)
        );
    }
}
