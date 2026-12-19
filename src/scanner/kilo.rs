//! Kilo Code CLI (`kilo`): an OpenCode fork with its own database,
//! `$XDG_DATA_HOME/kilo/kilo.db` (or `KILO_DB`). The schema and scanner are
//! OpenCode's; rows Kilo imported from Claude Code / Codex (marked with
//! `metadata.migrate`) are skipped because agf lists the originals.

use crate::error::AgfError;
use crate::model::{Agent, Session};

pub fn scan() -> Result<Vec<Session>, AgfError> {
    match crate::config::kilo_db_path()? {
        Some(path) => super::opencode::scan_db(&path, Agent::Kilo),
        None => Ok(Vec::new()),
    }
}
