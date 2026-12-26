use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::change_time::{change_time, listed};
use crate::config;
use crate::model::{Agent, Session};

// Since v0.12.0 the cache also stores `agf_version` (the writing binary's
// version); any mismatch on read forces a full rescan (issue #37). That makes
// per-release CACHE_VERSION bumps unnecessary for scanner-behavior changes —
// CACHE_VERSION only needs bumping for schema/interpretation changes that can
// ship *within* one package version (e.g. successive dev builds).
//
// Bumped to 6 in v0.11.3:
// - Cursor scanner now (a) walks both depth-3 .txt and depth-4 .jsonl layouts,
//   (b) reads chat metadata from the `meta` table of store.db, and (c) drops
//   .jsonl transcripts that have no matching store.db (orphans `cursor-agent`
//   itself refuses to resume). Cache entries written by 0.11.x would surface
//   the old orphan-laden list until each transcript's mtime happened to
//   change. Bumping the version forces a one-time rescan on upgrade so the
//   PR description's "35 orphans -> 0" claim actually holds for upgraders.
//
// Bumped to 5 after v0.11.1:
// - Pi scanner now keeps all user-message summaries instead of only the first
//   one, matching the History preview behavior of other agents.
//
// Bumped to 4 after v0.11.1:
// - Pi scanner now extracts first-user-message summaries from JSONL session
//   logs. Older cache entries stored empty Pi summaries with fresh mtimes, so
//   they would otherwise keep rendering only the project name until a source
//   file changed.
//
// Bumped to 3 in v0.11.0:
// - Hermes Agent registered (#34) so the per-agent cache map gains a new key.
// - Hermes session payloads now carry first-user-message previews (only on
//   CLI/TUI session ids) instead of bare source/model fallbacks; older cache
//   entries written by 0.10.x would surface as stale "cli session (...)"
//   summaries until the source DB mtime happens to change.
//   Bumping the version forces a one-time rescan on first 0.11.0 launch.
// Bumped to 7 in v0.13.0:
// - Oh My Pi (#56) and Yolop (#55) each add a new per-agent cache key.
// - Yolop worktree sessions use repo_root for the project name instead of the
//   generated session directory, and recover the original repository name via
//   `.git` indirection / parent-session metadata; its persisted titles,
//   canonical roots, timestamps, and short worktree slugs replace inferred
//   summaries, generated paths, and log-only times. Local dev builds can share a
//   package version, so agf_version alone cannot invalidate their old entries.
//
// Bumped to 8 in v0.13.1:
// - Claude's `data_sources` now includes `~/.claude/projects`, so entries
//   written by 0.13.0 carry an mtime taken from history.jsonl alone. That
//   mtime is older than the tree's, which would make every 0.13.0 entry look
//   stale-but-present in a confusing half state; a clean rescan is simpler.
// - Yolop timestamps are now clamped to a plausible window, so persisted
//   far-future values must not survive the upgrade and keep pinning sessions
//   to the top of the time sort.
// Bumped to 10 in v0.15.0: fingerprints include followed file-symlink targets
// and explicitly reject incomplete filesystem observations as fresh state.
// Bumped to 11: Antigravity agent registered.
// Bumped to 12: entries record when they were scanned.
const CACHE_VERSION: u32 = 12;

/// Age at which an entry is scanned again even though its fingerprint still
/// matches. A fingerprint only sees what the filesystem and `data_sources`
/// report: a volume without change times (FAT), a restored timestamp, or an
/// input nobody listed can hide a change. This bounds how long any of those
/// can last. The cached rows stay on screen during the rescan.
const MAX_ENTRY_AGE_MS: i64 = 24 * 60 * 60 * 1000;

/// The binary version stamped into every cache write; any mismatch on read
/// invalidates the whole cache (see `parse_cache`).
const AGF_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Serialize, Deserialize)]
struct CacheFile {
    version: u32,
    /// `CARGO_PKG_VERSION` of the binary that wrote the file. Defaults to ""
    /// for caches written before this field existed, which fails the version
    /// match in `parse_cache` and forces the rescan we want.
    #[serde(default)]
    agf_version: String,
    agents: HashMap<Agent, AgentCache>,
}

#[derive(Debug, Serialize, Deserialize)]
struct AgentCache {
    fingerprint: SourceFingerprint,
    /// See [`ScanFingerprint::scanned_at`].
    scanned_at: i64,
    sessions: Vec<CachedSession>,
}

impl AgentCache {
    /// Whether the entry still answers for a source in state `current`. A
    /// `scanned_at` in the future means the clock moved, so its age is unknown.
    fn is_fresh(&self, current: &SourceFingerprint, now_ms: i64) -> bool {
        current.is_complete()
            && self.fingerprint == *current
            && (0..=MAX_ENTRY_AGE_MS).contains(&now_ms.saturating_sub(self.scanned_at))
    }
}

/// The source state a scan saw, and when. They travel together because a scan
/// can be stored long after it ran: the TUI writes the cache when it exits.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScanFingerprint {
    pub source: SourceFingerprint,
    /// When the scan started, in Unix milliseconds.
    pub scanned_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SourceFingerprint {
    /// Lexical source identity catches configurable-root changes even when two
    /// directories happen to have identical metadata.
    sources: Vec<String>,
    newest_mtime_ns: u64,
    total_size: u64,
    entries: u64,
    /// Stable digest of entry paths and metadata, including file change times. Aggregate
    /// maxima/totals alone miss a same-size edit to an older file whenever a
    /// different file still owns the newest mtime.
    digest: String,
    #[serde(default)]
    complete: bool,
}

impl SourceFingerprint {
    pub(crate) fn is_complete(&self) -> bool {
        self.complete
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedSession {
    agent: Agent,
    session_id: String,
    project_name: String,
    project_path: String,
    summaries: Vec<String>,
    timestamp: i64,
    git_branch: Option<String>,
    worktree: Option<String>,
    recap: Option<String>,
    #[serde(default = "default_true")]
    interactive: bool,
}

const fn default_true() -> bool {
    true
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".cache"))
        .join("agf")
}

fn cache_path() -> PathBuf {
    cache_dir().join("sessions.json")
}

/// Lock file for one kind of shared edit, for [`crate::fsx::lock`]. Kept here
/// rather than beside the edited file, which can be the user's own shell rc or
/// a version-controlled config.
pub(crate) fn lock_path(name: &str) -> PathBuf {
    cache_dir().join(format!("{name}.lock"))
}

/// True when the `AGF_DEBUG` env var is set (any value), probed once per process.
pub(crate) fn debug_enabled() -> bool {
    static CACHE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| std::env::var("AGF_DEBUG").is_ok())
}

/// Borrowed mirror of [`CachedSession`] used when writing, so persisting a
/// large listing does not clone every string first. Field names and order
/// must match `CachedSession`.
#[derive(Serialize)]
struct CachedSessionRef<'a> {
    agent: Agent,
    session_id: &'a str,
    project_name: &'a str,
    project_path: &'a str,
    summaries: &'a [String],
    timestamp: i64,
    git_branch: Option<&'a str>,
    worktree: Option<&'a str>,
    recap: Option<&'a str>,
    interactive: bool,
}

/// Summaries kept per cached session.
const CACHED_SUMMARIES: usize = 10;

fn to_cached(s: &Session) -> CachedSessionRef<'_> {
    CachedSessionRef {
        agent: s.agent,
        session_id: &s.session_id,
        project_name: &s.project_name,
        project_path: &s.project_path,
        summaries: &s.summaries[..s.summaries.len().min(CACHED_SUMMARIES)],
        timestamp: s.timestamp,
        git_branch: s.git_branch.as_deref(),
        worktree: s.worktree.as_deref(),
        recap: s.recap.as_deref(),
        interactive: s.interactive,
    }
}

fn from_cached(c: CachedSession) -> Session {
    Session {
        agent: c.agent,
        session_id: c.session_id,
        project_name: c.project_name,
        project_path: c.project_path,
        summaries: c.summaries,
        timestamp: crate::model::normalize_timestamp(c.timestamp, 0),
        git_branch: c.git_branch,
        worktree: c.worktree,
        recap: c.recap,
        interactive: c.interactive,
    }
}

/// One agent's entry as written: either the prior entry carried over
/// verbatim or a fresh scan borrowed from the live session list.
#[derive(Serialize)]
#[serde(untagged)]
enum AgentCacheOut<'a> {
    Prior(AgentCache),
    Fresh {
        fingerprint: &'a SourceFingerprint,
        scanned_at: i64,
        sessions: Vec<CachedSessionRef<'a>>,
    },
}

/// Mirror of [`CacheFile`] for writing. A `BTreeMap` keeps the agent order,
/// and so the file bytes, stable between writes.
#[derive(Serialize)]
struct CacheFileOut<'a> {
    version: u32,
    agf_version: &'a str,
    agents: BTreeMap<Agent, AgentCacheOut<'a>>,
}

fn source_fingerprint(paths: &[PathBuf]) -> SourceFingerprint {
    use sha2::{Digest, Sha256};
    let mut fingerprint = SourceFingerprint {
        sources: paths
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect(),
        complete: true,
        ..SourceFingerprint::default()
    };
    fingerprint.sources.sort();
    // Walk roots and siblings in a fixed order and hash entries as they are
    // visited. Collecting and sorting every path first held a `PathBuf` per
    // entry (tens of MB on a large store) only to impose the same kind of
    // deterministic order.
    let mut roots: Vec<&PathBuf> = paths.iter().collect();
    roots.sort();
    roots.dedup();
    let mut hasher = Sha256::new();
    for root in roots {
        let link = match fs::symlink_metadata(root) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                fingerprint.complete = false;
                continue;
            }
        };
        // A root that is (or links to) a directory is walked; symlinks are
        // followed only at the root, like the scanners that open it.
        let is_dir = if link.file_type().is_symlink() {
            fs::metadata(root).is_ok_and(|target| target.is_dir())
        } else {
            link.is_dir()
        };
        if is_dir {
            record_dir(root, &mut fingerprint, &mut hasher);
            walk_fingerprint_dir(root, 1, &mut fingerprint, &mut hasher);
        } else {
            record_file_or_link(root, &link, None, &mut fingerprint, &mut hasher);
        }
    }
    fingerprint.digest = crate::text::hex_lower(&hasher.finalize());
    fingerprint
}

/// Deepest entry depth below a source root that is fingerprinted.
const MAX_FINGERPRINT_DEPTH: usize = 8;

/// Hash `dir`'s entries in file-name order, recursing into subdirectories
/// without following symlinks.
///
/// `DirEntry::file_type` comes from the directory listing and
/// `DirEntry::metadata` stats relative to the open directory, so each file
/// costs one `statx` without re-resolving its full path, and a directory
/// costs none: creating, removing or renaming a child already changes the
/// child paths hashed here, so its own metadata adds nothing.
fn walk_fingerprint_dir(
    dir: &std::path::Path,
    depth: usize,
    fingerprint: &mut SourceFingerprint,
    hasher: &mut sha2::Sha256,
) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        fingerprint.complete = false;
        return;
    };
    let mut entries = Vec::new();
    for entry in read_dir {
        match entry {
            Ok(entry) => entries.push(entry),
            Err(_) => fingerprint.complete = false,
        }
    }
    entries.sort_by_cached_key(fs::DirEntry::file_name);
    let change_times = listed(dir);
    for entry in entries {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            fingerprint.complete = false;
            continue;
        };
        if file_type.is_dir() {
            record_dir(&path, fingerprint, hasher);
            if depth < MAX_FINGERPRINT_DEPTH {
                walk_fingerprint_dir(&path, depth + 1, fingerprint, hasher);
            }
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            fingerprint.complete = false;
            continue;
        };
        let changed = change_times.get(&entry.file_name()).copied();
        record_file_or_link(&path, &metadata, changed, fingerprint, hasher);
    }
}

/// True for SQLite sidecars whose state says nothing about the data.
///
/// - `-shm` is the WAL's shared-memory index. Any open rebuilds or relocks
///   it, agf's own read-only opens included, so counting it made every scan
///   of a WAL store in a walked tree invalidate itself and never be cached.
/// - An empty `-wal` holds no frames, so the database reads exactly as if it
///   were absent; SQLite creates one on any open (agf's read-only opens
///   leave one behind) and deletes it on a writer's clean close.
fn is_inert_sqlite_sidecar(path: &std::path::Path, metadata: &fs::Metadata) -> bool {
    metadata.is_file()
        && path.file_name().is_some_and(|name| {
            let name = name.as_encoded_bytes();
            name.ends_with(b"-shm") || (metadata.len() == 0 && name.ends_with(b"-wal"))
        })
}

fn record_file_or_link(
    path: &std::path::Path,
    metadata: &fs::Metadata,
    changed: Option<i64>,
    fingerprint: &mut SourceFingerprint,
    hasher: &mut sha2::Sha256,
) {
    if is_inert_sqlite_sidecar(path, metadata) {
        return;
    }
    record_entry(path, metadata, changed, fingerprint, hasher);
    if !metadata.file_type().is_symlink() {
        return;
    }
    match fs::metadata(path) {
        Ok(target) if target.is_file() => {
            // Pi/Oh My Pi read file symlinks without walking linked
            // directories. Hash both the link and its actual target.
            match fs::canonicalize(path) {
                Ok(target_path) => record_entry(&target_path, &target, None, fingerprint, hasher),
                Err(_) => fingerprint.complete = false,
            }
        }
        Ok(_) => {}
        Err(_) => fingerprint.complete = false,
    }
}

const ENTRY_DIR: u8 = 1;

fn hash_entry(
    hasher: &mut sha2::Sha256,
    path: &std::path::Path,
    file_type: u8,
    mtime_ns: u64,
    size: u64,
    device: u64,
    inode: u64,
) {
    use sha2::Digest;
    let path = path.as_os_str().as_encoded_bytes();
    hasher.update((path.len() as u64).to_le_bytes());
    hasher.update(path);
    hasher.update([file_type]);
    hasher.update(mtime_ns.to_le_bytes());
    hasher.update(size.to_le_bytes());
    hasher.update(device.to_le_bytes());
    hasher.update(inode.to_le_bytes());
}

fn record_dir(
    path: &std::path::Path,
    fingerprint: &mut SourceFingerprint,
    hasher: &mut sha2::Sha256,
) {
    fingerprint.entries = fingerprint.entries.saturating_add(1);
    hash_entry(hasher, path, ENTRY_DIR, 0, 0, 0, 0);
}

fn record_entry(
    path: &std::path::Path,
    metadata: &fs::Metadata,
    changed: Option<i64>,
    fingerprint: &mut SourceFingerprint,
    hasher: &mut sha2::Sha256,
) {
    let mtime_ns = match metadata.modified() {
        Ok(time) => time
            .duration_since(std::time::SystemTime::UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX))
            .unwrap_or(0),
        Err(_) => {
            fingerprint.complete = false;
            0
        }
    };
    fingerprint.newest_mtime_ns = fingerprint.newest_mtime_ns.max(mtime_ns);
    fingerprint.total_size = fingerprint.total_size.saturating_add(metadata.len());
    fingerprint.entries = fingerprint.entries.saturating_add(1);
    let file_type = if metadata.is_dir() {
        ENTRY_DIR
    } else if metadata.is_file() {
        2
    } else if metadata.file_type().is_symlink() {
        3
    } else {
        4
    };
    #[cfg(unix)]
    let (device, inode) = {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let (device, inode) = (0, 0);
    hash_entry(
        hasher,
        path,
        file_type,
        mtime_ns,
        metadata.len(),
        device,
        inode,
    );
    // An edit can keep the size and restore the old mtime, but not the change
    // time the filesystem maintains.
    if metadata.is_file()
        && let Some((time, nanos)) = change_time(path, metadata, changed)
    {
        use sha2::Digest;
        hasher.update(time.to_le_bytes());
        hasher.update(nanos.to_le_bytes());
    }
}

pub(crate) fn agent_fingerprint(agent: Agent) -> SourceFingerprint {
    let mut fingerprint = source_fingerprint(&config::data_sources(agent));
    // Cursor names a project only by a lossy slug, and its scanner drops the
    // sessions of a slug that matches no folder. Which folders exist is
    // therefore an input like any file: without it, a project that was
    // unmounted or moved during one scan stayed hidden after it came back.
    if agent == Agent::CursorAgent {
        match crate::scanner::cursor_agent::resolved_projects(OUTSIDE_PROBE_LIMIT) {
            Some(projects) => fingerprint.sources.extend(projects),
            None => fingerprint.complete = false,
        }
    }
    fingerprint
}

/// Fingerprint several agents at once. Each walk is dominated by `lstat`
/// latency, so the agents' trees are walked on separate threads.
fn agent_fingerprints(agents: &[Agent]) -> HashMap<Agent, SourceFingerprint> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = agents
            .iter()
            .map(|&agent| (agent, scope.spawn(move || agent_fingerprint(agent))))
            .collect();
        handles
            .into_iter()
            .map(|(agent, handle)| {
                // A panicking walk must read as "not observed", never as fresh.
                let fingerprint = handle.join().unwrap_or_default();
                (agent, fingerprint)
            })
            .collect()
    })
}

/// Validate raw cache-file content. The cache is usable only when (a) it
/// parses, (b) the schema `version` matches, and (c) it was written by this
/// exact binary version. (c) exists because scanner behavior can change
/// between releases without a schema change — issue #37: mtime checks can't
/// distinguish "the data didn't change" from "the data didn't change but its
/// interpretation just did", so every upgrade pays one full rescan instead of
/// silently serving per-session payloads shaped by an older binary.
fn parse_cache(content: &str, binary_version: &str) -> Result<CacheFile, String> {
    let cache: CacheFile =
        serde_json::from_str(content).map_err(|e| format!("cache parse failed: {e}"))?;
    if cache.version != CACHE_VERSION {
        return Err(format!(
            "cache schema version {} != {}",
            cache.version, CACHE_VERSION
        ));
    }
    if cache.agf_version != binary_version {
        let by = if cache.agf_version.is_empty() {
            "an older agf (pre-agf_version)"
        } else {
            cache.agf_version.as_str()
        };
        return Err(format!("cache built by {by}, current {binary_version}"));
    }
    Ok(cache)
}

/// Load cached sessions. Returns (sessions, stale_agents).
/// stale_agents are agents whose data sources have changed since cache was written.
pub fn load_cache() -> (Vec<Session>, Vec<Agent>) {
    let loaded = load_cache_detailed();
    (loaded.sessions, loaded.stale)
}

/// Longest a launch waits for answers from project folders, which live outside
/// the agents' stores. Each takes microseconds; the limit is for a project on
/// an unresponsive mount.
const OUTSIDE_PROBE_LIMIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Result of [`load_cache_detailed`].
pub struct LoadedCache {
    pub sessions: Vec<Session>,
    /// Agents whose sources changed since the cache was written.
    pub stale: Vec<Agent>,
    /// Fingerprints observed while loading, for the stale agents. Passing
    /// them to the rescan as its `before` snapshot saves one full walk of
    /// each stale agent's tree.
    pub fingerprints: HashMap<Agent, SourceFingerprint>,
}

pub fn load_cache_detailed() -> LoadedCache {
    let path = cache_path();
    let installed = config::installed_agents();
    let content = match fs::read_to_string(&path) {
        Ok(c) => c,
        Err(_) => {
            return LoadedCache {
                sessions: Vec::new(),
                stale: installed,
                fingerprints: HashMap::new(),
            };
        }
    };

    // Walk the agents' sources while the cache file is parsed.
    let (parsed, mut current) = std::thread::scope(|scope| {
        let walk = scope.spawn(|| agent_fingerprints(&installed));
        let parsed = parse_cache(&content, AGF_VERSION);
        (parsed, walk.join().unwrap_or_default())
    });
    drop(content);
    let mut cache = match parsed {
        Ok(c) => c,
        Err(why) => {
            if debug_enabled() {
                eprintln!("[agf] {why} → rescanning");
            }
            return LoadedCache {
                sessions: Vec::new(),
                stale: installed,
                fingerprints: current,
            };
        }
    };

    let mut sessions = Vec::new();
    let mut stale = Vec::new();
    let mut fingerprints = HashMap::new();
    let now_ms = crate::time::now_ms();

    for agent in installed {
        let current_fingerprint = current.remove(&agent).unwrap_or_default();

        match cache.agents.remove(&agent) {
            Some(ac) => {
                // Stale-while-revalidate: cached payload remains visible until
                // a successful worker result replaces it.
                if !ac.is_fresh(&current_fingerprint, now_ms) {
                    stale.push(agent);
                    fingerprints.insert(agent, current_fingerprint);
                }
                sessions.extend(
                    ac.sessions
                        .into_iter()
                        .filter(|cached| crate::model::valid_resume_id(&cached.session_id))
                        .map(from_cached),
                );
            }
            None => {
                stale.push(agent);
                fingerprints.insert(agent, current_fingerprint);
            }
        }
    }

    // Claude rows show each project's live branch, which lives outside every
    // fingerprinted source, so a checkout never makes the entry stale.
    crate::scanner::claude::refresh_branches(&mut sessions, OUTSIDE_PROBE_LIMIT);
    sessions.sort_by(|a, b| crate::model::compare_sessions(a, b, crate::model::SortMode::Time));
    LoadedCache {
        sessions,
        stale,
        fingerprints,
    }
}

/// Write all sessions to cache, grouped by agent.
///
/// `skip_agents` lists agents whose background scan did not complete this
/// run (e.g. the user exited the TUI before the worker finished); for those
/// we preserve the prior cache entry verbatim so we don't accidentally
/// persist an empty session list with a fresh `mtime`, which would mark the
/// agent "fresh" on the next launch and hide its sessions.
pub fn write_cache(
    sessions: &[Session],
    skip_agents: &std::collections::HashSet<Agent>,
    invalidate_agents: &std::collections::HashSet<Agent>,
    observed_fingerprints: &HashMap<Agent, ScanFingerprint>,
) {
    let candidates: Vec<Agent> = config::installed_agents()
        .into_iter()
        .filter(|agent| !skip_agents.contains(agent) && !invalidate_agents.contains(agent))
        .filter(|agent| {
            observed_fingerprints
                .get(agent)
                .is_some_and(|observed| observed.source.is_complete())
        })
        .collect();
    // Nothing was rescanned and nothing must be dropped: the file on disk is
    // already current. The TUI calls this on every exit, so without this
    // check each launch re-read, re-serialized and fsynced the whole cache.
    if candidates.is_empty() && invalidate_agents.is_empty() {
        return;
    }

    let path = cache_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let Ok(_lock) = crate::fsx::lock(&lock_path("sessions")) else {
        return;
    };

    // Start from prior entries. Agents not scanned by this process must remain
    // byte-for-byte associated with the fingerprint they were loaded under;
    // recomputing a newer fingerprint beside old payload would make stale data
    // appear fresh after an append-vs-exit race.
    // gates this on schema AND binary version: entries written by another
    // binary are exactly the stale data issue #37 is about, so on upgrade we
    // drop them and let the next launch rescan those agents instead.
    let mut prior_agents = fs::read_to_string(&path)
        .ok()
        .and_then(|content| parse_cache(&content, AGF_VERSION).ok())
        .map(|prior| prior.agents)
        .unwrap_or_default();
    let mut changed = false;
    for agent in invalidate_agents {
        changed |= prior_agents.remove(agent).is_some();
    }

    // Each entry is stored under the fingerprint its scan observed, never a
    // newer one. If a source changed after that scan, the next launch's
    // fingerprint differs from the stored one and the agent is rescanned, so
    // re-walking every scanned tree here to detect that change bought nothing
    // but another full walk per agent.
    //
    // Keep an entry that is still fresh, since rewriting it would change
    // nothing but the file's mtime, and one from a later scan than ours: a
    // window left open for days must not bring its old rows back on exit.
    let now_ms = crate::time::now_ms();
    let fresh: Vec<(Agent, &ScanFingerprint)> = candidates
        .iter()
        .filter_map(|agent| Some((*agent, observed_fingerprints.get(agent)?)))
        .filter(|(agent, observed)| {
            prior_agents.get(agent).is_none_or(|prior| {
                !prior.is_fresh(&observed.source, now_ms)
                    && !(observed.scanned_at..=now_ms).contains(&prior.scanned_at)
            })
        })
        .collect();
    changed |= !fresh.is_empty();
    if !changed {
        return;
    }

    let mut agents: BTreeMap<Agent, AgentCacheOut<'_>> = prior_agents
        .into_iter()
        .map(|(agent, entry)| (agent, AgentCacheOut::Prior(entry)))
        .collect();
    for (agent, observed) in fresh {
        let agent_sessions = sessions
            .iter()
            .filter(|s| s.agent == agent)
            .map(to_cached)
            .collect();
        agents.insert(
            agent,
            AgentCacheOut::Fresh {
                fingerprint: &observed.source,
                scanned_at: observed.scanned_at,
                sessions: agent_sessions,
            },
        );
    }

    let cache = CacheFileOut {
        version: CACHE_VERSION,
        agf_version: AGF_VERSION,
        agents,
    };

    // Best-effort: a cache we failed to persist just costs the next launch
    // a rescan, so there is nothing actionable to report here. Serialize
    // straight into the temp file instead of building the JSON in memory.
    let written = crate::fsx::write_atomic_with(&path, |out| {
        serde_json::to_writer(out, &cache).map_err(std::io::Error::other)
    });
    if written.is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
    }
}

/// One agent's scan result, streamed back from a worker thread.
pub struct ScanResult {
    pub agent: Agent,
    pub sessions: Result<crate::scanner::CompletedScan, String>,
}

/// Spawn one worker thread per stale agent. Each worker sends its result on
/// `tx` as soon as it finishes — the TUI can ingest results progressively
/// without blocking on the slowest scanner.
///
/// The returned `JoinHandle` resolves once every worker has finished; the
/// caller can use it to know when the channel will close.
///
/// `before` holds fingerprints from [`load_cache_detailed`], reused as each
/// scan's `before` snapshot.
pub fn start_stale_scan(
    stale: &[Agent],
    mut before: HashMap<Agent, SourceFingerprint>,
) -> std::sync::mpsc::Receiver<ScanResult> {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    let debug = debug_enabled();
    let installed: std::collections::HashSet<Agent> =
        crate::config::installed_agents().into_iter().collect();
    let stale: Vec<Agent> = stale
        .iter()
        .copied()
        .filter(|a| installed.contains(a))
        .collect();

    let (tx, rx) = mpsc::channel();
    for agent in stale {
        let tx = tx.clone();
        let before = before.remove(&agent);
        thread::spawn(move || {
            let start = Instant::now();
            let sessions = std::panic::catch_unwind(move || {
                crate::scanner::scan_agent_consistent_from(agent, before)
            })
            .map_err(|_| "scanner panicked".to_string())
            .and_then(|result| result);
            if debug {
                match &sessions {
                    Ok(scan) => eprintln!(
                        "[agf] {:?} scan: {} sessions in {:?}",
                        agent,
                        scan.sessions.len(),
                        start.elapsed()
                    ),
                    Err(error) => eprintln!(
                        "[agf] {:?} scan failed in {:?}: {error}",
                        agent,
                        start.elapsed()
                    ),
                }
            }
            // Receiver dropped (TUI exited): silently ignore.
            let _ = tx.send(ScanResult { agent, sessions });
        });
    }
    // Drop the original sender so the receiver closes once all workers finish.
    drop(tx);
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_source_digest_preserves_legacy_cache_encoding() {
        let fingerprint = source_fingerprint(&[]);
        assert!(fingerprint.complete);
        assert_eq!(
            fingerprint.digest,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
    use std::io::Write;
    use std::time::{Duration, SystemTime};

    fn temp_source(label: &str) -> PathBuf {
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "agf-cache-{label}-{}-{stamp}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ))
    }

    fn cache_json(version: u32, agf_version: Option<&str>) -> String {
        let mut v = serde_json::json!({
            "version": version,
            "agents": {}
        });
        if let Some(av) = agf_version {
            v["agf_version"] = serde_json::Value::String(av.to_string());
        }
        v.to_string()
    }

    #[test]
    fn parse_cache_accepts_matching_schema_and_binary_version() {
        let json = cache_json(CACHE_VERSION, Some(AGF_VERSION));
        assert!(parse_cache(&json, AGF_VERSION).is_ok());
    }

    #[test]
    fn parse_cache_rejects_schema_version_mismatch() {
        let json = cache_json(CACHE_VERSION + 1, Some(AGF_VERSION));
        let err = parse_cache(&json, AGF_VERSION).unwrap_err();
        assert!(err.contains("schema version"), "unexpected: {err}");
    }

    #[test]
    fn parse_cache_rejects_binary_version_mismatch() {
        let json = cache_json(CACHE_VERSION, Some("0.0.1"));
        let err = parse_cache(&json, AGF_VERSION).unwrap_err();
        assert!(err.contains("cache built by 0.0.1"), "unexpected: {err}");
    }

    #[test]
    fn parse_cache_rejects_pre_agf_version_caches() {
        // Caches written before the field existed carry no `agf_version` key;
        // the serde default "" must fail the match and force a rescan.
        let json = cache_json(CACHE_VERSION, None);
        let err = parse_cache(&json, AGF_VERSION).unwrap_err();
        assert!(err.contains("pre-agf_version"), "unexpected: {err}");
    }

    #[test]
    fn parse_cache_rejects_garbage() {
        let err = parse_cache("not json", AGF_VERSION).unwrap_err();
        assert!(err.contains("cache parse failed"), "unexpected: {err}");
    }

    #[test]
    fn cache_file_round_trips_and_agent_serializes_as_variant_name() {
        // Protects the on-disk format: `Agent` unit variants must serialize
        // as their exact variant-name strings — the same strings the old
        // hand-rolled agent_to_str/agent_from_str mapping produced.
        assert_eq!(
            serde_json::to_string(&Agent::ClaudeCode).unwrap(),
            "\"ClaudeCode\""
        );

        let mut agents = HashMap::new();
        agents.insert(
            Agent::ClaudeCode,
            AgentCache {
                fingerprint: SourceFingerprint {
                    sources: vec!["/source".to_string()],
                    newest_mtime_ns: 42,
                    total_size: 7,
                    entries: 1,
                    digest: "fixture".to_string(),
                    complete: true,
                },
                scanned_at: 1,
                sessions: vec![CachedSession {
                    agent: Agent::ClaudeCode,
                    session_id: "sid".to_string(),
                    project_name: "proj".to_string(),
                    project_path: "/p".to_string(),
                    summaries: vec!["hello".to_string()],
                    timestamp: 7,
                    git_branch: Some("main".to_string()),
                    worktree: None,
                    recap: None,
                    interactive: true,
                }],
            },
        );
        let cache = CacheFile {
            version: CACHE_VERSION,
            agf_version: AGF_VERSION.to_string(),
            agents,
        };

        let json = serde_json::to_string(&cache).unwrap();
        assert!(json.contains("\"ClaudeCode\""), "unexpected json: {json}");

        let parsed = parse_cache(&json, AGF_VERSION).expect("round-trip parse");
        let entry = &parsed.agents[&Agent::ClaudeCode];
        assert_eq!(entry.fingerprint.newest_mtime_ns, 42);
        assert_eq!(entry.fingerprint.digest, "fixture");
        assert_eq!(entry.sessions.len(), 1);
        assert_eq!(entry.sessions[0].agent, Agent::ClaudeCode);
        assert_eq!(entry.sessions[0].session_id, "sid");
        assert_eq!(entry.sessions[0].git_branch.as_deref(), Some("main"));
    }

    /// Runs in a child process with HOME/PATH/XDG_CACHE_HOME pointed at a
    /// fixture, like the Yolop cache test, so the real cache is never touched.
    #[cfg(unix)]
    #[test]
    fn unchanged_cache_is_not_rewritten_and_round_trips_by_value() {
        const CHILD_ENV: &str = "AGF_CACHE_UNCHANGED_FIXTURE_CHILD";
        if std::env::var_os(CHILD_ENV).is_none() {
            use std::os::unix::fs::PermissionsExt;
            let home = temp_source("unchanged-home");
            fs::create_dir_all(home.join("bin")).unwrap();
            let executable = home.join("bin/claude");
            fs::write(&executable, b"").unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "cache::tests::unchanged_cache_is_not_rewritten_and_round_trips_by_value",
                    "--nocapture",
                ])
                .env_clear()
                .env("HOME", &home)
                .env("PATH", home.join("bin"))
                .env("XDG_CONFIG_HOME", home.join("config"))
                .env("XDG_DATA_HOME", home.join("data"))
                .env("XDG_CACHE_HOME", home.join("cache"))
                .env(CHILD_ENV, "1")
                .current_dir(&home)
                .output()
                .unwrap();
            fs::remove_dir_all(home).unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let claude = home.join(".claude");
        let project = claude.join("projects/-tmp-p");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("sid-1.jsonl"), b"{\"cwd\":\"/tmp/p\"}\n").unwrap();
        fs::write(
            claude.join("history.jsonl"),
            b"{\"display\":\"real prompt\",\"project\":\"/tmp/p\",\"sessionId\":\"sid-1\",\"timestamp\":1785542405000}\n",
        )
        .unwrap();
        let path = cache_path();
        assert!(path.starts_with(&home));

        let scan = crate::scanner::scan_agent_consistent(Agent::ClaudeCode).unwrap();
        let observed = HashMap::from([(Agent::ClaudeCode, scan.fingerprint.clone().unwrap())]);
        let none = std::collections::HashSet::new();
        write_cache(&scan.sessions, &none, &none, &observed);
        let written = fs::read(&path).unwrap();
        let old = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();

        // TUI exit with nothing rescanned, and a rescan that observed the
        // same source state: neither may rewrite the file.
        write_cache(&scan.sessions, &none, &none, &HashMap::new());
        write_cache(&scan.sessions, &none, &none, &observed);
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), old);
        assert_eq!(fs::read(&path).unwrap(), written);

        let (sessions, stale) = load_cache();
        assert!(stale.is_empty(), "{stale:?}");
        assert_eq!(sessions.len(), 1);
        let (loaded, scanned) = (&sessions[0], &scan.sessions[0]);
        assert_eq!(loaded.session_id, scanned.session_id);
        assert_eq!(loaded.project_path, scanned.project_path);
        assert_eq!(loaded.summaries, ["real prompt"]);
        assert_eq!(loaded.timestamp, scanned.timestamp);

        // Past the age limit, or dated in the future, an unchanged entry is
        // scanned again; its rows stay visible until then, and storing the
        // new scan makes it fresh even though the fingerprint is the same.
        let fresh: serde_json::Value = serde_json::from_slice(&written).unwrap();
        let entry = |cache: &serde_json::Value| {
            let agents = cache["agents"].as_object().unwrap();
            assert_eq!(agents.len(), 1);
            agents.values().next().unwrap()["scanned_at"]
                .as_i64()
                .unwrap()
        };
        let scanned_at = entry(&fresh);
        for shift in [-MAX_ENTRY_AGE_MS - 1000, 60 * 60 * 1000] {
            let mut aged = fresh.clone();
            for agent in aged["agents"].as_object_mut().unwrap().values_mut() {
                agent["scanned_at"] = (scanned_at + shift).into();
            }
            fs::write(&path, aged.to_string()).unwrap();
            let (sessions, stale) = load_cache();
            assert_eq!((sessions.len(), stale), (1, vec![Agent::ClaudeCode]));
            write_cache(&scan.sessions, &none, &none, &observed);
            let stored = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert!(entry(&stored) >= scanned_at);
            assert!(load_cache().1.is_empty());
        }

        // A window left open stores its scan late. The entry keeps the time of
        // the scan, and never replaces the result of a later one, not even
        // when the sources have changed since.
        let _ = fs::remove_file(&path);
        let mut late = observed.clone();
        let scan_time = &mut late.get_mut(&Agent::ClaudeCode).unwrap().scanned_at;
        *scan_time -= 2 * MAX_ENTRY_AGE_MS;
        let late_time = *scan_time;
        let stored = || serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        write_cache(&[], &none, &none, &late);
        assert_eq!(entry(&stored()), late_time);
        assert_eq!(load_cache().1, [Agent::ClaudeCode]);
        write_cache(&scan.sessions, &none, &none, &observed);
        late.get_mut(&Agent::ClaudeCode).unwrap().source.total_size += 1;
        write_cache(&[], &none, &none, &late);
        assert_eq!(entry(&stored()), scanned_at);
        assert_eq!(load_cache().0.len(), 1);

        // An appended transcript makes the agent stale again.
        fs::write(project.join("sid-1.jsonl"), b"{\"cwd\":\"/tmp/p\"}\n{}\n").unwrap();
        assert_eq!(load_cache().1, [Agent::ClaudeCode]);
    }

    #[test]
    fn fingerprint_distinguishes_changes_within_one_second() {
        let path = temp_source("nanoseconds");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(b"a").unwrap();
        file.set_modified(
            SystemTime::UNIX_EPOCH
                + Duration::from_secs(1_700_000_000)
                + Duration::from_millis(100),
        )
        .unwrap();
        let first = source_fingerprint(std::slice::from_ref(&path));
        file.set_modified(
            SystemTime::UNIX_EPOCH
                + Duration::from_secs(1_700_000_000)
                + Duration::from_millis(200),
        )
        .unwrap();
        let second = source_fingerprint(std::slice::from_ref(&path));
        assert_ne!(first, second);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn fingerprint_includes_source_identity_and_wal_size() {
        let db = temp_source("db");
        let wal = temp_source("db-wal");
        std::fs::write(&db, b"db").unwrap();
        let before = source_fingerprint(&[db.clone(), wal.clone()]);
        std::fs::write(&wal, b"new wal contents").unwrap();
        let after = source_fingerprint(&[db.clone(), wal.clone()]);
        assert_ne!(before, after);
        let other = source_fingerprint(std::slice::from_ref(&db));
        assert_ne!(after.sources, other.sources);
        let _ = std::fs::remove_file(db);
        let _ = std::fs::remove_file(wal);
    }

    #[test]
    fn fingerprint_treats_an_empty_wal_like_a_missing_one() {
        let dir = temp_source("empty-wal");
        fs::create_dir(&dir).unwrap();
        let db = dir.join("store.db");
        let wal = dir.join("store.db-wal");
        let sources = [db.clone(), wal.clone()];
        // A WAL database a writer closed cleanly: no `-wal` left.
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t (x); INSERT INTO t VALUES (1);")
            .unwrap();
        drop(writer);
        assert!(!wal.exists());
        let closed = source_fingerprint(&sources);
        // agf's own read-only open leaves an empty `-wal` behind.
        let reader = crate::scanner::store_util::open_read_only(&db).unwrap();
        let _: i64 = reader
            .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
            .unwrap();
        drop(reader);
        assert!(fs::metadata(&wal).is_ok_and(|wal| wal.len() == 0) || !wal.exists());
        assert_eq!(source_fingerprint(&sources), closed);
        // An empty log a writer left, or one recreated with a new inode.
        fs::write(&wal, b"").unwrap();
        assert_eq!(source_fingerprint(&sources), closed);

        // Frames in the log are data.
        fs::write(&wal, b"frames").unwrap();
        assert_ne!(source_fingerprint(&sources), closed);
        // The same holds inside a walked directory.
        let tree = dir.join("tree");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join("chat.db"), b"db").unwrap();
        let walked = source_fingerprint(std::slice::from_ref(&tree));
        fs::write(tree.join("chat.db-wal"), b"").unwrap();
        assert_eq!(source_fingerprint(std::slice::from_ref(&tree)), walked);
        // Only a WAL sidecar is exempt: other empty files still count.
        let index = dir.join("projects.json");
        let without = source_fingerprint(std::slice::from_ref(&index));
        fs::write(&index, b"").unwrap();
        assert_ne!(source_fingerprint(std::slice::from_ref(&index)), without);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn fingerprint_ignores_the_shm_file_a_read_only_open_touches() {
        let dir = temp_source("shm");
        fs::create_dir(&dir).unwrap();
        let db = dir.join("store.db");
        let writer = rusqlite::Connection::open(&db).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t (x); INSERT INTO t VALUES (1);")
            .unwrap();
        let read = || {
            let reader = crate::scanner::store_util::open_read_only(&db).unwrap();
            let _: i64 = reader
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))
                .unwrap();
        };
        let walk = || source_fingerprint(std::slice::from_ref(&dir));

        // With a live writer: reading changes nothing, a commit does.
        let live = walk();
        read();
        assert_eq!(walk(), live);
        writer.execute("INSERT INTO t VALUES (2)", []).unwrap();
        assert_ne!(walk(), live);

        // After a clean close each open recreates the sidecars.
        drop(writer);
        let closed = walk();
        for _ in 0..2 {
            read();
            assert_eq!(walk(), closed);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn fingerprint_detects_same_size_edit_to_non_newest_entry() {
        let dir = temp_source("non-newest");
        std::fs::create_dir_all(&dir).unwrap();
        let older = dir.join("older");
        let newest = dir.join("newest");
        std::fs::write(&older, b"old").unwrap();
        std::fs::write(&newest, b"top").unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        std::fs::File::options()
            .write(true)
            .open(&older)
            .unwrap()
            .set_modified(base + Duration::from_secs(1))
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&newest)
            .unwrap()
            .set_modified(base + Duration::from_secs(3))
            .unwrap();
        let first = source_fingerprint(std::slice::from_ref(&dir));

        // Same total size and still older than `newest`: aggregate
        // newest-mtime/size/count fingerprints cannot see this change.
        std::fs::write(&older, b"new").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&older)
            .unwrap()
            .set_modified(base + Duration::from_secs(2))
            .unwrap();
        let second = source_fingerprint(std::slice::from_ref(&dir));

        assert_eq!(first.newest_mtime_ns, second.newest_mtime_ns);
        assert_eq!(first.total_size, second.total_size);
        assert_eq!(first.entries, second.entries);
        assert_ne!(first.digest, second.digest);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn fingerprint_detects_in_place_edit_with_restored_mtime() {
        let dir = temp_source("restored-mtime");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("metadata.json");
        fs::write(&path, b"old").unwrap();
        let original = fs::metadata(&path).unwrap();
        // As a source of its own and as an entry of a walked directory.
        let sources = [path.clone(), dir.clone()];
        let observe = || {
            sources
                .each_ref()
                .map(|s| source_fingerprint(std::slice::from_ref(s)))
        };
        let restore_mtime = |path: &std::path::Path| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(original.modified().unwrap())
                .unwrap();
        };
        let first = observe();

        // Even a filesystem with whole-second timestamps must see a new ctime.
        std::thread::sleep(Duration::from_millis(1100));
        fs::write(&path, b"new").unwrap();
        restore_mtime(&path);
        let second = observe();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(original.ino(), fs::metadata(&path).unwrap().ino());
        }
        // Reading the file, as every scan does, is not a change.
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(second, observe());

        // Another file with the same size and mtime takes its place.
        let replacement = dir.join("replacement");
        fs::write(&replacement, b"two").unwrap();
        restore_mtime(&replacement);
        fs::rename(&replacement, &path).unwrap();
        let third = observe();

        for (before, after) in first.iter().zip(&second).chain(second.iter().zip(&third)) {
            assert_eq!(before.newest_mtime_ns, after.newest_mtime_ns);
            assert_eq!(before.total_size, after.total_size);
            assert_eq!(before.entries, after.entries);
            assert_ne!(before.digest, after.digest);
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn fingerprint_missing_sources_are_complete_but_read_errors_are_not() {
        let path = temp_source("observation");
        let missing = source_fingerprint(std::slice::from_ref(&path));
        assert!(missing.is_complete());
        // A NUL-containing lookup fails before touching the filesystem on
        // every platform; a file-as-parent lookup may instead be NotFound.
        let unreadable = source_fingerprint(&[path.join("\0")]);
        assert!(!unreadable.is_complete());
    }

    #[test]
    #[cfg(unix)]
    fn fingerprint_follows_file_targets_but_not_directory_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = temp_source("symlinks");
        fs::create_dir(&dir).unwrap();
        let source = dir.join("sessions");
        let external = dir.join("external");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&external).unwrap();
        let target = external.join("session.jsonl");
        fs::write(&target, b"old").unwrap();
        let base = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(base)
            .unwrap();
        symlink(&target, source.join("session.jsonl")).unwrap();
        symlink(&external, source.join("linked-directory")).unwrap();
        symlink(&source, source.join("loop")).unwrap();
        let first = source_fingerprint(std::slice::from_ref(&source));
        assert!(first.is_complete());

        fs::write(&target, b"new").unwrap();
        fs::File::options()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(base + Duration::from_secs(1))
            .unwrap();
        let edited = source_fingerprint(std::slice::from_ref(&source));
        assert!(edited.is_complete());
        assert_eq!(first.entries, edited.entries);
        assert_eq!(first.total_size, edited.total_size);
        assert_ne!(first.digest, edited.digest);

        // Replacing the target with identical size/mtime changes its inode.
        let replacement = external.join("replacement");
        fs::write(&replacement, b"two").unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(base + Duration::from_secs(1))
            .unwrap();
        fs::rename(&replacement, &target).unwrap();
        let replaced = source_fingerprint(std::slice::from_ref(&source));
        assert_ne!(edited.digest, replaced.digest);

        // An unrelated file under the linked directory is not traversed.
        fs::write(external.join("unscanned.jsonl"), b"not a source").unwrap();
        assert_eq!(replaced, source_fingerprint(std::slice::from_ref(&source)));

        fs::remove_file(&target).unwrap();
        assert!(!source_fingerprint(std::slice::from_ref(&source)).is_complete());
        let _ = fs::remove_dir_all(dir);
    }
}
