//! End-to-end checks for the SQLite/JSON metadata harnesses: each test builds
//! a provider store from its documented schema under a temporary HOME, runs
//! the real `agf` binary, and verifies discovery, resume plans and that the
//! store is left byte-for-byte untouched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

struct Fixture {
    root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "agf-harness-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("home")).unwrap();
        let root = root.canonicalize().unwrap();
        Self {
            home: root.join("home"),
            root,
        }
    }

    fn project(&self, name: &str) -> String {
        let path = self.root.join(name);
        fs::create_dir_all(&path).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn command(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agf"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", self.root.join("config"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("APPDATA", self.root.join("appdata"))
            .env("LOCALAPPDATA", self.root.join("localappdata"))
            .env("PATH", self.root.join("absent-bin"))
            .env("OPENAI_API_KEY", "must-not-leak")
            .current_dir(&self.root);
        #[cfg(windows)]
        {
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
            // Windows resolves the profile folder without reading HOME or
            // USERPROFILE, so name each store through its documented
            // override, at the same paths the defaults use elsewhere. (Cline
            // reads HOME itself; Goose's Windows store is under APPDATA.)
            command
                .env("COPILOT_HOME", self.home.join(".copilot"))
                .env("AUGGIE_CODING_AGENT_DIR", self.home.join(".augment"))
                .env("XDG_DATA_HOME", self.home.join(".local/share"))
                .env("VIBE_HOME", self.home.join(".vibe"))
                .env("FACTORY_HOME_OVERRIDE", &self.home);
        }
        command
    }

    fn json_with(&self, env: &[(&str, &str)], args: &[&str]) -> Value {
        let mut command = self.command();
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!value.to_string().contains("must-not-leak"));
        value
    }

    fn sessions(&self, env: &[(&str, &str)], agent: &str) -> Vec<Value> {
        let result = self.json_with(
            env,
            &[
                "search",
                "--agent",
                agent,
                "--include-summaries",
                "--include-non-interactive",
                "--limit",
                "100",
            ],
        );
        result["data"]["sessions"].as_array().unwrap().clone()
    }

    fn plan(&self, env: &[(&str, &str)], agent: &str, id: &str, mode: Option<&str>) -> Value {
        let mut args = vec![
            "resume-plan",
            id,
            "--agent",
            agent,
            "--include-non-interactive",
        ];
        if let Some(mode) = mode {
            args.extend(["--mode", mode]);
        }
        self.json_with(env, &args)["data"]["plan"].clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn find<'a>(sessions: &'a [Value], id: &str) -> &'a Value {
    sessions
        .iter()
        .find(|session| session["session_id"] == id)
        .unwrap_or_else(|| panic!("missing {id} in {sessions:?}"))
}

fn ids(sessions: &[Value]) -> Vec<String> {
    let mut ids: Vec<_> = sessions
        .iter()
        .map(|session| session["session_id"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    ids
}

/// Bytes and mtime of every file under `root`, to prove scans never write.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if !path.to_string_lossy().ends_with("-shm") {
                // The WAL index is shared memory every reader maps, not data.
                let metadata = path.metadata().unwrap();
                files.push((
                    path.clone(),
                    fs::read(&path).unwrap(),
                    metadata.modified().unwrap(),
                ));
            }
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files
}

#[test]
fn goose_sessions_are_listed_from_a_live_wal_database() {
    let fixture = Fixture::new("goose");
    let project = fixture.project("goose project");
    let data = fixture.root.join("xdg-data");
    // Goose keeps its data under %APPDATA%\Block\goose on Windows and
    // ignores XDG_DATA_HOME there.
    let db = if cfg!(windows) {
        fixture
            .root
            .join("appdata/Block/goose/data/sessions/sessions.db")
    } else {
        data.join("goose/sessions/sessions.db")
    };
    let store = db.parent().unwrap().to_path_buf();
    fs::create_dir_all(&store).unwrap();
    // A legacy transcript Goose has already imported must not appear twice.
    fs::write(db.with_file_name("20240101_1.jsonl"), b"{}\n").unwrap();
    let writer = rusqlite::Connection::open(&db).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '',
                 description TEXT NOT NULL DEFAULT '', session_type TEXT NOT NULL DEFAULT 'user',
                 working_dir TEXT NOT NULL, created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
                 updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, archived_at TIMESTAMP,
                 parent_session_id TEXT);
             CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, message_id TEXT,
                 session_id TEXT NOT NULL, role TEXT NOT NULL, content_json TEXT NOT NULL,
                 created_timestamp INTEGER NOT NULL, metadata_json TEXT);",
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO sessions (id, name, session_type, working_dir, updated_at)
             VALUES ('20261218_1', 'Parser work', 'user', ?1, '2026-12-18 09:00:00'),
                    ('20261218_2', 'Nightly', 'scheduled', ?1, '2026-12-18 08:00:00')",
            [&project],
        )
        .unwrap();
    writer
        .execute(
            "INSERT INTO messages (session_id, role, content_json, created_timestamp)
             VALUES ('20261218_1', 'user', ?1, 1797585164)",
            [json!([{"type": "text", "text": "fix the flaky parser"}]).to_string()],
        )
        .unwrap();
    let before = snapshot(&store);
    let env = [("XDG_DATA_HOME", data.to_str().unwrap())];
    let sessions = fixture.sessions(&env, "goose");
    assert_eq!(ids(&sessions), ["20261218_1", "20261218_2"]);
    let main = find(&sessions, "20261218_1");
    assert_eq!(main["agent"], "goose");
    assert_eq!(main["interactive"], true);
    assert_eq!(main["timestamp_ms"], 1_797_585_164_000_i64);
    assert_eq!(
        main["summaries"],
        json!(["Parser work", "fix the flaky parser"])
    );
    assert_eq!(find(&sessions, "20261218_2")["interactive"], false);
    let plan = fixture.plan(&env, "goose", "20261218_1", None);
    assert_eq!(plan["program"], "goose");
    assert_eq!(
        plan["args"],
        json!(["session", "--resume", "--session-id", "20261218_1"])
    );
    assert_eq!(plan["cwd"], json!(project));
    assert_eq!(snapshot(&store), before);
    drop(writer);
}

#[test]
fn copilot_sessions_combine_the_index_with_session_folders() {
    let fixture = Fixture::new("copilot");
    let project = fixture.project("copilot project");
    let home = fixture.home.join(".copilot");
    let indexed = "0f6c3c7e-1b7a-4a59-9a43-6b1f0b6f5a01";
    let unindexed = "1a2b3c4d-0000-4000-8000-000000000002";
    for (id, prompt) in [(indexed, "add tests"), (unindexed, "unindexed prompt")] {
        let dir = home.join("session-state").join(id);
        fs::create_dir_all(&dir).unwrap();
        let events = [
            json!({"type": "session.start", "id": "1", "timestamp": "2026-12-18T09:00:00Z",
                   "data": {"context": {"cwd": project, "branch": "main"}}}),
            json!({"type": "user.message", "id": "2", "timestamp": "2026-12-18T09:01:00Z",
                   "data": {"content": prompt}}),
        ];
        let body: String = events.iter().map(|event| format!("{event}\n")).collect();
        fs::write(dir.join("events.jsonl"), body).unwrap();
    }
    let db = rusqlite::Connection::open(home.join("session-store.db")).unwrap();
    db.execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT, repository TEXT, host_type TEXT, branch TEXT, summary TEXT, created_at TEXT, updated_at TEXT);").unwrap();
    db.execute(
        "INSERT INTO sessions VALUES (?1, ?2, 'o/r', 'github', 'feature', 'Indexed summary', '2026-12-18 09:00:00', '2026-12-18 09:12:44')",
        [indexed, project.as_str()],
    )
    .unwrap();
    drop(db);
    let before = snapshot(&home);
    let sessions = fixture.sessions(&[], "copilot");
    assert_eq!(ids(&sessions), [indexed, unindexed]);
    let first = find(&sessions, indexed);
    assert_eq!(first["summaries"], json!(["Indexed summary", "add tests"]));
    assert_eq!(first["git_branch"], "feature");
    assert_eq!(first["timestamp_ms"], 1_797_585_164_000_i64);
    assert_eq!(find(&sessions, unindexed)["git_branch"], "main");
    let plan = fixture.plan(&[], "copilot", indexed, Some("plan"));
    assert_eq!(
        plan["args"],
        json!([format!("--resume={indexed}"), "--mode", "plan"])
    );
    assert_eq!(plan["cwd"], json!(project));
    assert_eq!(snapshot(&home), before);
}

#[test]
fn auggie_sessions_reuse_the_pi_format_with_titles() {
    let fixture = Fixture::new("auggie");
    let project = fixture.project("auggie-project");
    // Auggie encodes the process cwd, which is never a `\\?\` verbatim path
    // on Windows; the fixture's canonical path is one, and `?` cannot be in a
    // Windows file name.
    let encoded = format!(
        "--{}--",
        project
            .strip_prefix(r"\\?\")
            .unwrap_or(&project)
            .trim_start_matches(['/', '\\'])
            .replace(['/', '\\', ':'], "-")
    );
    let id = "019e14f4-c9a5-76dc-b7b6-0613e602a620";
    let dir = fixture.home.join(".augment/sessions-v2").join(encoded);
    fs::create_dir_all(dir.join(format!("{id}.files"))).unwrap();
    let lines = [
        json!({"type": "session", "version": 3, "id": id, "timestamp": "2026-12-18T09:00:00Z", "cwd": project}),
        json!({"type": "message", "message": {"role": "user", "content": [{"type": "text", "text": "port the scanner"}]}}),
        json!({"type": "session_info", "name": "Scanner port"}),
    ];
    let body: String = lines.iter().map(|line| format!("{line}\n")).collect();
    fs::write(dir.join(format!("{id}.jsonl")), body).unwrap();
    let sessions = fixture.sessions(&[], "auggie");
    assert_eq!(ids(&sessions), [id]);
    assert_eq!(
        sessions[0]["summaries"],
        json!(["Scanner port", "port the scanner"])
    );
    let plan = fixture.plan(&[], "auggie", id, None);
    assert_eq!(plan["args"], json!(["--session", id]));
    assert_eq!(plan["cwd"], json!(project));
}

#[test]
fn kilo_reads_its_own_database_and_skips_imported_sessions() {
    let fixture = Fixture::new("kilo");
    let project = fixture.project("kilo-project");
    let data = fixture.home.join(".local/share/kilo");
    fs::create_dir_all(&data).unwrap();
    // OpenCode's database must never be read for Kilo.
    let opencode = fixture.home.join(".local/share/opencode");
    fs::create_dir_all(&opencode).unwrap();
    fs::write(opencode.join("kilo.db"), b"decoy").unwrap();
    let db = rusqlite::Connection::open(data.join("kilo.db")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE session (id TEXT PRIMARY KEY, project_id TEXT NOT NULL, parent_id TEXT,
             slug TEXT NOT NULL, directory TEXT NOT NULL, title TEXT NOT NULL, version TEXT NOT NULL,
             metadata TEXT, time_created INTEGER NOT NULL, time_updated INTEGER NOT NULL,
             time_archived INTEGER);",
    )
    .unwrap();
    db.execute(
        r#"INSERT INTO session VALUES
             ('ses_kilo', 'p', NULL, 's', ?1, 'Kilo task', '1', NULL, 1, 1797585164000, NULL),
             ('ses_codex', 'p', NULL, 's', ?1, 'From Codex', '1', '{"migrate":{"format":"codex","id":"x"}}', 1, 1797585164000, NULL)"#,
        [&project],
    )
    .unwrap();
    let sessions = fixture.sessions(&[], "kilo");
    assert_eq!(ids(&sessions), ["ses_kilo"]);
    assert_eq!(sessions[0]["agent_name"], "Kilo Code");
    let plan = fixture.plan(&[], "kilo", "ses_kilo", Some("auto (approve non-denied)"));
    assert_eq!(plan["program"], "kilo");
    assert_eq!(plan["args"], json!(["-s", "ses_kilo", "--auto"]));
    assert_eq!(fixture.sessions(&[], "opencode").len(), 0);
    drop(db);
}

#[test]
fn cline_lists_cli_sessions_from_the_shared_index() {
    let fixture = Fixture::new("cline");
    let project = fixture.project("cline-project");
    let db_dir = fixture.home.join(".cline/data/db");
    fs::create_dir_all(&db_dir).unwrap();
    let db = rusqlite::Connection::open(db_dir.join("sessions.db")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE sessions (session_id TEXT PRIMARY KEY, source TEXT NOT NULL,
             started_at TEXT NOT NULL, interactive INTEGER NOT NULL, cwd TEXT NOT NULL,
             workspace_root TEXT NOT NULL, parent_session_id TEXT,
             is_subagent INTEGER NOT NULL DEFAULT 0, prompt TEXT, metadata_json TEXT,
             updated_at TEXT NOT NULL);",
    )
    .unwrap();
    for (id, source, subagent) in [
        ("1797585164000_aaaaa", "cli", 0),
        ("1797585164001_bbbbb", "subagent", 1),
        ("1797585164002_ccccc", "vscode", 0),
    ] {
        db.execute(
            "INSERT INTO sessions VALUES (?1, ?2, '2026-12-18T09:00:00.000Z', 1, ?3, ?3, NULL, ?4,
                 'tidy the cli', '{\"title\":\"Tidy CLI\"}', '2026-12-18T09:12:44.000Z')",
            rusqlite::params![id, source, project, subagent],
        )
        .unwrap();
    }
    let before = snapshot(&db_dir);
    let sessions = fixture.sessions(&[], "cline");
    assert_eq!(
        ids(&sessions),
        ["1797585164000_aaaaa", "1797585164001_bbbbb"]
    );
    let main = find(&sessions, "1797585164000_aaaaa");
    assert_eq!(main["interactive"], true);
    assert_eq!(main["summaries"], json!(["Tidy CLI", "tidy the cli"]));
    assert_eq!(find(&sessions, "1797585164001_bbbbb")["interactive"], false);
    let plan = fixture.plan(
        &[],
        "cline",
        "1797585164000_aaaaa",
        Some("yolo (no approval)"),
    );
    assert_eq!(
        plan["args"],
        json!(["--id", "1797585164000_aaaaa", "--yolo"])
    );
    assert_eq!(plan["cwd"], json!(project));
    assert_eq!(snapshot(&db_dir), before);
    drop(db);
}

#[test]
fn crush_reads_each_project_database_from_the_index() {
    let fixture = Fixture::new("crush");
    let project = fixture.project("crush-project");
    let data_dir = PathBuf::from(&project).join(".crush");
    fs::create_dir_all(&data_dir).unwrap();
    let global = fixture.home.join(".local/share/crush");
    fs::create_dir_all(&global).unwrap();
    fs::write(
        global.join("projects.json"),
        json!({"projects": [{"path": project, "data_dir": data_dir,
                             "last_accessed": "2026-12-18T09:00:00Z"}]})
        .to_string(),
    )
    .unwrap();
    let db = rusqlite::Connection::open(data_dir.join("crush.db")).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT NOT NULL,
             message_count INTEGER NOT NULL DEFAULT 0, updated_at INTEGER NOT NULL,
             created_at INTEGER NOT NULL);
         CREATE TABLE messages (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, role TEXT NOT NULL,
             parts TEXT NOT NULL DEFAULT '[]', created_at INTEGER NOT NULL,
             updated_at INTEGER NOT NULL);
         INSERT INTO sessions VALUES ('crush-1', NULL, 'Add retries', 2, 1797585164, 1797580000);
         INSERT INTO sessions VALUES ('crush-task', 'crush-1', 'Sub task', 1, 1797585000, 1797585000);",
    )
    .unwrap();
    db.execute(
        "INSERT INTO messages VALUES ('m1', 'crush-1', 'user', ?1, 1797580001, 1797580001)",
        [json!([{"type": "text", "data": {"text": "add retries to the client"}}]).to_string()],
    )
    .unwrap();
    let before = snapshot(&data_dir);
    let sessions = fixture.sessions(&[], "crush");
    assert_eq!(ids(&sessions), ["crush-1", "crush-task"]);
    let main = find(&sessions, "crush-1");
    assert_eq!(
        main["summaries"],
        json!(["Add retries", "add retries to the client"])
    );
    assert_eq!(main["project_path"], json!(project));
    assert_eq!(main["timestamp_ms"], 1_797_585_164_000_i64);
    assert_eq!(find(&sessions, "crush-task")["interactive"], false);
    let plan = fixture.plan(&[], "crush", "crush-1", Some("yolo (block dangerous)"));
    assert_eq!(plan["args"], json!(["-s", "crush-1", "-y"]));
    assert_eq!(plan["cwd"], json!(project));
    assert_eq!(snapshot(&data_dir), before);
    drop(db);
}

#[test]
fn vibe_reads_unified_meta_files_from_a_relocated_save_dir() {
    let fixture = Fixture::new("vibe");
    let project = fixture.project("vibe-project");
    let vibe_home = fixture.home.join(".vibe");
    fs::create_dir_all(&vibe_home).unwrap();
    let save_dir = fixture.root.join("vibe logs");
    fs::write(
        vibe_home.join("config.toml"),
        format!(
            "[session_logging]\nsave_dir = {}\n",
            json!(save_dir.to_string_lossy())
        ),
    )
    .unwrap();
    let id = "3f2a9c1b-df78-472d-b173-23012c8b26af";
    let dir = save_dir.join("unified").join(id);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("meta.json"),
        json!({"session_id": id, "parent_session_id": null,
               "start_time": "2026-12-18T09:00:00+00:00", "end_time": "2026-12-18T09:12:44+00:00",
               "environment": {"working_directory": project}, "title": "Fix flaky parser test",
               "archived_at": null})
        .to_string(),
    )
    .unwrap();
    // The default location is not consulted once save_dir is configured.
    let default = vibe_home.join("logs/session/unified/decoy");
    fs::create_dir_all(&default).unwrap();
    fs::write(
        default.join("meta.json"),
        json!({"session_id": "decoy"}).to_string(),
    )
    .unwrap();
    let sessions = fixture.sessions(&[], "vibe");
    assert_eq!(ids(&sessions), [id]);
    assert_eq!(sessions[0]["summaries"], json!(["Fix flaky parser test"]));
    assert_eq!(sessions[0]["timestamp_ms"], 1_797_585_164_000_i64);
    let plan = fixture.plan(&[], "mistral-vibe", id, Some("auto-approve (yolo)"));
    assert_eq!(plan["args"], json!(["--resume", id, "--auto-approve"]));
    assert_eq!(plan["cwd"], json!(project));
}

#[test]
fn droid_reads_nested_and_flat_session_files() {
    let fixture = Fixture::new("droid");
    let project = fixture.project("droid-project");
    let sessions_dir = fixture.home.join(".factory/sessions");
    let id = "0c9e1a52-0000-4000-8000-000000000001";
    let file = sessions_dir
        .join("-droid-project")
        .join(format!("{id}.jsonl"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    let records = [
        json!({"type": "session_start", "id": id, "title": "Speed up CI", "cwd": project}),
        json!({"type": "message", "id": "m1", "timestamp": "2026-12-18T09:12:44Z",
               "message": {"role": "user", "content": [{"type": "text", "text": "make CI faster"}]}}),
    ];
    let body: String = records.iter().map(|record| format!("{record}\n")).collect();
    fs::write(&file, body).unwrap();
    let sessions = fixture.sessions(&[], "droid");
    assert_eq!(ids(&sessions), [id]);
    assert_eq!(
        sessions[0]["summaries"],
        json!(["Speed up CI", "make CI faster"])
    );
    let plan = fixture.plan(&[], "droid", id, None);
    assert_eq!(plan["args"], json!(["--resume", id]));
    assert_eq!(plan["cwd"], json!(project));
}

// Windows resolves the profile independently of HOME and USERPROFILE.
#[cfg(unix)]
#[test]
fn rovo_uses_metadata_and_restores_the_selected_workspace() {
    let fixture = Fixture::new("rovo");
    let project = fixture.project("Rovo's project");
    let id = "cdef0123-4567-489a-bcde-0123456789ab";
    let dir = fixture.home.join(".rovo/sessions").join(id);
    fs::create_dir_all(&dir).unwrap();
    let meta = dir.join("metadata.json");
    let snapshot = dir.join("session_context.json");
    let metadata = json!({"workspace_path": project, "title": "Check migrations"}).to_string();
    let context =
        json!({"id": id, "prompts": ["private prompt"], "message_history": []}).to_string();
    fs::write(&meta, &metadata).unwrap();
    fs::write(&snapshot, &context).unwrap();

    let sessions = fixture.sessions(&[], "rovo");
    assert_eq!(ids(&sessions), [id]);
    assert_eq!(sessions[0]["summaries"], json!(["Check migrations"]));
    assert!(!sessions[0].to_string().contains("private prompt"));
    let plan = fixture.plan(&[], "rovo", id, None);
    assert_eq!(plan["args"], json!(["run", "--restore", id]));
    assert_eq!(plan["cwd"], project);
    assert_eq!(fs::read_to_string(&meta).unwrap(), metadata);
    assert_eq!(fs::read_to_string(&snapshot).unwrap(), context);

    fs::write(&meta, metadata.replace("Check migrations", "New title")).unwrap();
    assert_eq!(
        fixture.sessions(&[], "rovo")[0]["summaries"],
        json!(["New title"])
    );
    fs::remove_file(snapshot).unwrap();
    assert!(fixture.sessions(&[], "rovo").is_empty());
}

/// `agf list` answers from the cache, which only covers installed agents, so
/// this puts stub executables on PATH. (`agf search` always rescans.)
#[cfg(unix)]
#[test]
fn cached_listings_follow_changes_outside_the_store() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = Fixture::new("cached");
    let bin = PathBuf::from(fixture.project("bin"));
    for name in ["claude", "gemini", "cursor-agent"] {
        fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        fs::set_permissions(bin.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = bin.to_string_lossy().into_owned();
    let list = |agent: &str| {
        fixture.json_with(
            &[("PATH", &path)],
            &["list", "--agent", agent, "--format", "json"],
        )[0]
        .clone()
    };
    let project = fixture.project("repo");
    let elsewhere = PathBuf::from(fixture.project("elsewhere"));

    let head = Path::new(&project).join(".git/HEAD");
    fs::create_dir_all(head.parent().unwrap()).unwrap();
    fs::write(&head, "ref: refs/heads/main\n").unwrap();
    let id = "11111111-1111-4111-8111-111111111111";
    let claude = fixture.home.join(".claude");
    fs::create_dir_all(claude.join("projects")).unwrap();
    symlink(&elsewhere, claude.join("projects/-repo")).unwrap();
    fs::write(
        claude.join("history.jsonl"),
        json!({"display": "hello", "project": project, "sessionId": id,
               "timestamp": 1_766_000_000_000_i64})
        .to_string(),
    )
    .unwrap();
    let transcript = elsewhere.join(format!("{id}.jsonl"));
    let cwd = |worktree: &str| {
        let cwd = format!("{project}/.claude/worktrees/{worktree}");
        json!({"type": "user", "cwd": cwd}).to_string()
    };
    fs::write(&transcript, cwd("first")).unwrap();
    let row = list("claude");
    assert_eq!(row["git_branch"], "main");
    assert_eq!(row["worktree"], "first");

    fs::write(&head, "ref: refs/heads/feature\n").unwrap();
    assert_eq!(list("claude")["git_branch"], "feature");
    fs::write(&transcript, cwd("second-one")).unwrap();
    assert_eq!(list("claude")["worktree"], "second-one");

    let gemini = fixture.home.join(".gemini");
    fs::create_dir_all(gemini.join("tmp")).unwrap();
    fs::create_dir_all(elsewhere.join("chats")).unwrap();
    symlink(&elsewhere, gemini.join("tmp/repo")).unwrap();
    fs::write(
        gemini.join("projects.json"),
        json!({"projects": {&project: "repo"}}).to_string(),
    )
    .unwrap();
    for title in ["first title", "second, longer title"] {
        fs::write(
            elsewhere.join("chats/session-1.json"),
            json!({"sessionId": "g-1", "lastUpdated": "2026-08-01T00:00:00Z",
                   "summary": title, "messages": []})
            .to_string(),
        )
        .unwrap();
        assert_eq!(list("gemini")["summaries"][0], json!(title));
    }

    // Cursor hides sessions whose project folder does not exist.
    let moved = fixture.root.join("moved");
    let slug = moved.to_string_lossy()[1..].replace('/', "-");
    let transcripts = fixture
        .home
        .join(".cursor/projects")
        .join(slug)
        .join("agent-transcripts");
    fs::create_dir_all(&transcripts).unwrap();
    fs::write(transcripts.join(format!("{id}.txt")), "user:\nhello\n").unwrap();
    assert_eq!(list("cursor-agent"), Value::Null);
    fs::create_dir(&moved).unwrap();
    assert_eq!(list("cursor-agent")["project_path"], json!(moved));
    fs::remove_dir(&moved).unwrap();
    assert_eq!(list("cursor-agent"), Value::Null);
}

#[test]
fn new_providers_are_listed_in_capabilities() {
    let fixture = Fixture::new("capabilities");
    let capabilities = fixture.json_with(&[], &["capabilities"]);
    let providers = capabilities["data"]["providers"].as_array().unwrap();
    for (id, name, command) in [
        ("goose", "Goose", "goose"),
        ("copilot", "Copilot CLI", "copilot"),
        ("auggie", "Auggie", "auggie"),
        ("kilo", "Kilo Code", "kilo"),
        ("cline", "Cline", "cline"),
        ("crush", "Crush", "crush"),
        ("vibe", "Mistral Vibe", "vibe"),
        ("droid", "Factory Droid", "droid"),
        ("rovo", "Rovo CLI", "rovo"),
    ] {
        let provider = providers
            .iter()
            .find(|provider| provider["id"] == id)
            .unwrap_or_else(|| panic!("missing provider {id}"));
        assert_eq!(provider["name"], name);
        assert_eq!(provider["command"], command);
    }
}
