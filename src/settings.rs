use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Auto,
    Dark,
    Light,
}

impl Appearance {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::Dark,
            Self::Dark => Self::Light,
            Self::Light => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct Settings {
    #[serde(default)]
    pub appearance: Appearance,
    #[serde(default)]
    pub sort_by: Option<String>, // "time", "name", "agent"
    #[serde(default)]
    pub max_sessions: Option<usize>, // limit number of sessions loaded
    #[serde(default = "default_summary_search_count")]
    pub summary_search_count: usize, // number of summaries included in fuzzy search (default 5)
    #[serde(default = "default_search_scope")]
    pub search_scope: String, // "name_path" (default) | "all"
    #[serde(default)]
    pub editor: Option<String>, // editor command (e.g. "code", "cursor"). Falls back to $EDITOR/$VISUAL
    #[serde(default)]
    pub pinned_sessions: Vec<String>, // session IDs pinned to top of list
    #[serde(default)]
    pub show_recap: bool, // show Claude Code recap (away_summary) instead of last prompt
    #[serde(default)]
    pub include_non_interactive: bool, // include Codex subagents/exec sessions
}

fn default_summary_search_count() -> usize {
    5
}

fn default_search_scope() -> String {
    "name_path".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            appearance: Appearance::default(),
            sort_by: None,
            max_sessions: None,
            summary_search_count: default_summary_search_count(),
            search_scope: default_search_scope(),
            editor: None,
            pinned_sessions: Vec::new(),
            show_recap: false,
            include_non_interactive: false,
        }
    }
}

impl Settings {
    pub fn config_path() -> PathBuf {
        config_path()
    }
}

impl Settings {
    pub fn load() -> Self {
        Self::load_from(&config_path(), |diagnostic| eprintln!("{diagnostic}"))
    }

    fn load_from(path: &Path, report: impl FnOnce(&str)) -> Self {
        match fs::read_to_string(path) {
            Ok(content) => match toml::from_str::<Settings>(&content) {
                Ok(s) => s,
                Err(_) => {
                    // TOML errors can contain source lines and rejected values.
                    report(&format!(
                        "[agf] invalid TOML/settings at {}: using defaults",
                        path.display()
                    ));
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    /// Write what changed since `base`, the settings this window last loaded
    /// or saved, to config.toml. Everything else in the file stays as it is
    /// now, including what other windows saved in the meantime.
    pub fn save_changes(&self, base: &Self) -> io::Result<()> {
        let path = config_path();
        self.save_changes_to(base, &path, &crate::cache::lock_path("config"))
            .map_err(|error| io::Error::new(error.kind(), save_error_diagnostic(&path, &error)))
    }

    fn save_changes_to(&self, base: &Self, path: &Path, lock: &Path) -> io::Result<()> {
        crate::fsx::update(path, lock, |current| {
            // Only a missing file is a new configuration. Never overwrite an
            // unreadable or malformed existing document with default settings.
            let mut document: toml::Table = current.unwrap_or_default().parse().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid TOML configuration")
            })?;
            let before = document.clone();
            self.merge_changes(base, &mut document)?;
            Ok((document != before).then(|| document.to_string()))
        })
        .map(|_| ())
    }

    fn merge_changes(&self, base: &Self, document: &mut toml::Table) -> io::Result<()> {
        if self.appearance != base.appearance {
            if self.appearance == Appearance::Auto {
                document.remove("appearance");
            } else {
                let label = self.appearance.label().to_ascii_lowercase();
                document.insert("appearance".into(), label.into());
            }
        }
        if self.search_scope != base.search_scope {
            document.insert("search_scope".into(), self.search_scope.clone().into());
        }
        if self.summary_search_count != base.summary_search_count {
            let count = i64::try_from(self.summary_search_count)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
            document.insert("summary_search_count".into(), count.into());
        }
        if self.show_recap != base.show_recap {
            if self.show_recap {
                document.insert("show_recap".into(), true.into());
            } else {
                document.remove("show_recap");
            }
        }
        // Pins are a set that several windows add to and remove from, so apply
        // this window's additions and removals, not its whole list.
        if self.pinned_sessions != base.pinned_sessions {
            let mut pins = match document.remove("pinned_sessions") {
                None => Vec::new(),
                Some(toml::Value::Array(pins)) => pins,
                Some(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "pinned_sessions is not a list",
                    ));
                }
            };
            let has = |pins: &[toml::Value], id: &str| pins.iter().any(|p| p.as_str() == Some(id));
            pins.retain(|pin| {
                pin.as_str().is_none_or(|id| {
                    self.pinned_sessions.iter().any(|kept| kept == id)
                        || !base.pinned_sessions.iter().any(|known| known == id)
                })
            });
            for id in &self.pinned_sessions {
                if !base.pinned_sessions.contains(id) && !has(&pins, id) {
                    pins.push(id.clone().into());
                }
            }
            if !pins.is_empty() {
                document.insert("pinned_sessions".into(), pins.into());
            }
        }
        Ok(())
    }
}

fn save_error_diagnostic(path: &Path, error: &io::Error) -> String {
    // Render only the category, never an error payload that may embed config.
    format!(
        "[agf] could not save config at {} ({:?})",
        path.display(),
        error.kind()
    )
}

fn config_path() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
        .join("agf")
        .join("config.toml")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TempDir(PathBuf);

    /// Save `settings` as a window that loaded the defaults.
    fn save(dir: &TempDir, settings: &Settings, path: &Path) -> io::Result<()> {
        settings.save_changes_to(&Settings::default(), path, &dir.lock())
    }

    fn table(path: &Path) -> toml::Table {
        fs::read_to_string(path).unwrap().parse().unwrap()
    }

    impl TempDir {
        /// Beside the directory, so tests can count what is inside it.
        fn lock(&self) -> PathBuf {
            self.0.with_extension("lock")
        }

        fn new() -> Self {
            static NEXT_ID: AtomicU64 = AtomicU64::new(0);
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "agf-settings-{}-{stamp}-{}",
                std::process::id(),
                NEXT_ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
            let _ = fs::remove_file(self.lock());
        }
    }

    #[test]
    fn appearance_round_trip_preserves_unrelated_configuration() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "editor = 'code'\n[sources]\ncodex = '/custom'\n").unwrap();
        let mut base = Settings::default();
        for appearance in [Appearance::Dark, Appearance::Light, Appearance::Auto] {
            let next = Settings {
                appearance,
                ..Settings::default()
            };
            next.save_changes_to(&base, &path, &dir.lock()).unwrap();
            base = next;
            let loaded = Settings::load_from(&path, |_| panic!("valid appearance rejected"));
            assert_eq!(loaded.appearance, appearance);
            let saved: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
            assert_eq!(saved["editor"].as_str(), Some("code"));
            assert_eq!(saved["sources"]["codex"].as_str(), Some("/custom"));
        }
        assert!(!fs::read_to_string(&path).unwrap().contains("appearance"));
    }

    #[test]
    fn appearance_defaults_and_cycle_are_explicit() {
        assert_eq!(
            toml::from_str::<Settings>("").unwrap().appearance,
            Appearance::Auto
        );
        assert!(toml::from_str::<Settings>("appearance = 'invalid'").is_err());
        assert_eq!(Appearance::Auto.next(), Appearance::Dark);
        assert_eq!(Appearance::Dark.next(), Appearance::Light);
        assert_eq!(Appearance::Light.next(), Appearance::Auto);
    }

    #[test]
    fn load_diagnostics_do_not_echo_config_secrets() {
        const SECRET: &str = "PRIVATE_CONFIG_SENTINEL_739182";
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        for original in [
            format!("api_key = \"{SECRET}\" trailing\n"),
            format!("summary_search_count = \"{SECRET}\"\n"),
        ] {
            fs::write(&path, &original).unwrap();
            let mut diagnostic = String::new();
            let settings = Settings::load_from(&path, |message| diagnostic.push_str(message));
            assert_eq!(
                settings.summary_search_count,
                default_summary_search_count()
            );
            assert_eq!(
                diagnostic,
                format!(
                    "[agf] invalid TOML/settings at {}: using defaults",
                    path.display()
                )
            );
            assert!(!diagnostic.contains(SECRET));
            assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        }
    }

    #[test]
    fn save_diagnostics_do_not_echo_config_secrets_or_error_payloads() {
        const SECRET: &str = "PRIVATE_CONFIG_SENTINEL_739183";
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        let original = format!("api_key = \"{SECRET}\" trailing\n");
        fs::write(&path, &original).unwrap();
        let error = save(&dir, &Settings::default(), &path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(error.to_string(), "invalid TOML configuration");
        let diagnostic = save_error_diagnostic(&path, &error);
        assert!(diagnostic.contains("InvalidData"));
        assert!(!diagnostic.contains(SECRET));
        assert!(!save_error_diagnostic(&path, &io::Error::other(SECRET)).contains(SECRET));
        assert_eq!(fs::read(&path).unwrap(), original.as_bytes());
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
    }

    #[test]
    fn editable_save_preserves_malformed_and_non_utf8_config() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        for original in [b"[sources\nsecret = 'keep'".as_slice(), b"editor = '\xff'"] {
            fs::write(&path, original).unwrap();
            let error = save(&dir, &Settings::default(), &path).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 1);
        }
    }

    #[test]
    fn editable_save_reports_non_not_found_read_errors() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::create_dir(&path).unwrap();
        let marker = path.join("keep");
        fs::write(&marker, b"original").unwrap();
        assert!(save(&dir, &Settings::default(), &path).is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"original");
    }

    #[test]
    fn save_writes_only_what_changed() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "editor = 'code'\nshow_recap = true\npinned_sessions = ['old']\n[sources]\ncodex = '/custom'\n").unwrap();
        let base = Settings::load_from(&path, |_| panic!("valid config rejected"));
        // Nothing changed: not even the formatting is touched.
        let original = fs::read(&path).unwrap();
        base.save_changes_to(&base, &path, &dir.lock()).unwrap();
        assert_eq!(fs::read(&path).unwrap(), original);

        let changed = Settings {
            search_scope: "all".into(),
            show_recap: false,
            pinned_sessions: Vec::new(),
            ..base.clone()
        };
        changed.save_changes_to(&base, &path, &dir.lock()).unwrap();
        let expected = "editor = 'code'\nsearch_scope = 'all'\n[sources]\ncodex = '/custom'\n";
        assert_eq!(table(&path), expected.parse().unwrap());
    }

    #[test]
    fn windows_keep_each_others_changes() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "pinned_sessions = ['a', 'b']\n").unwrap();
        let base = Settings::load_from(&path, |_| panic!("valid config rejected"));
        let save = |change: &dyn Fn(&mut Settings)| {
            let mut window = base.clone();
            change(&mut window);
            window.save_changes_to(&base, &path, &dir.lock()).unwrap();
        };
        save(&|window| window.pinned_sessions.push("c".into()));
        save(&|window| window.appearance = Appearance::Dark);
        save(&|window| window.pinned_sessions.retain(|pin| pin != "a"));
        // Pinned in two windows: listed once.
        save(&|window| window.pinned_sessions.push("c".into()));
        let expected = "appearance = 'dark'\npinned_sessions = ['b', 'c']\n";
        assert_eq!(table(&path), expected.parse().unwrap());
    }

    #[test]
    fn simultaneous_saves_all_land() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        let base = Settings::default();
        let start = std::sync::Barrier::new(16);
        std::thread::scope(|scope| {
            for i in 0..16 {
                let (dir, path, base, start) = (&dir, &path, &base, &start);
                scope.spawn(move || {
                    let mut window = base.clone();
                    window.pinned_sessions.push(format!("pin-{i:02}"));
                    start.wait();
                    window.save_changes_to(base, path, &dir.lock()).unwrap();
                });
            }
        });
        let mut pins = Settings::load_from(&path, |_| panic!("config corrupted")).pinned_sessions;
        pins.sort();
        let all: Vec<String> = (0..16).map(|i| format!("pin-{i:02}")).collect();
        assert_eq!(pins, all);
    }

    #[test]
    fn save_creates_missing_config_and_reports_bad_parent() {
        let dir = TempDir::new();
        let path = dir.0.join("nested/config.toml");
        let changed = Settings {
            show_recap: true,
            ..Settings::default()
        };
        save(&dir, &changed, &path).unwrap();
        assert_eq!(table(&path), "show_recap = true".parse().unwrap());
        assert!(save(&dir, &changed, &path.join("config.toml")).is_err());
        assert!(path.is_file());
    }

    #[test]
    fn save_refuses_a_pin_list_it_does_not_understand() {
        let dir = TempDir::new();
        let path = dir.0.join("config.toml");
        fs::write(&path, "pinned_sessions = 'a'\n").unwrap();
        let changed = Settings {
            pinned_sessions: vec!["b".into()],
            ..Settings::default()
        };
        let error = save(&dir, &changed, &path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), b"pinned_sessions = 'a'\n");
    }
}
