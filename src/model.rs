use std::fmt;

use crate::shell::CommandShell;

/// Reject native CLI option injection while preserving literal ID contents.
pub fn valid_resume_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 1024 && !id.starts_with('-') && !id.chars().any(char::is_control)
}

// Serde derives are load-bearing for the session cache: unit variants
// serialize as their exact variant names ("ClaudeCode", "Codex", ...), which
// is the on-disk format of ~/.cache/agf/sessions.json.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[allow(clippy::enum_variant_names)]
pub enum Agent {
    ClaudeCode,
    Codex,
    Grok,
    Kimi,
    Qwen,
    OpenCode,
    Pi,
    OhMyPi,
    Kiro,
    CursorAgent,
    Gemini,
    Hermes,
    Yolop,
    PrimeAgent,
    Antigravity,
    Muse,
    Goose,
    Copilot,
    Auggie,
    Kilo,
    Cline,
    Crush,
    Vibe,
    Droid,
    Rovo,
}

impl fmt::Display for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Agent::ClaudeCode => write!(f, "Claude Code"),
            Agent::Codex => write!(f, "Codex"),
            Agent::Grok => write!(f, "Grok Build"),
            Agent::Kimi => write!(f, "Kimi Code"),
            Agent::Qwen => write!(f, "Qwen Code"),
            Agent::OpenCode => write!(f, "OpenCode"),
            Agent::Pi => write!(f, "pi"),
            Agent::OhMyPi => write!(f, "Oh My Pi"),
            Agent::Kiro => write!(f, "Kiro"),
            Agent::CursorAgent => write!(f, "Cursor CLI"),
            Agent::Gemini => write!(f, "Gemini"),
            Agent::Hermes => write!(f, "Hermes"),
            Agent::Yolop => write!(f, "Yolop"),
            Agent::PrimeAgent => write!(f, "Prime Agent"),
            Agent::Antigravity => write!(f, "Antigravity"),
            Agent::Muse => write!(f, "Muse Code"),
            Agent::Goose => write!(f, "Goose"),
            Agent::Copilot => write!(f, "Copilot CLI"),
            Agent::Auggie => write!(f, "Auggie"),
            Agent::Kilo => write!(f, "Kilo Code"),
            Agent::Cline => write!(f, "Cline"),
            Agent::Crush => write!(f, "Crush"),
            Agent::Vibe => write!(f, "Mistral Vibe"),
            Agent::Droid => write!(f, "Factory Droid"),
            Agent::Rovo => write!(f, "Rovo CLI"),
        }
    }
}

impl Agent {
    pub fn color(&self) -> (u8, u8, u8) {
        match self {
            Agent::ClaudeCode => (217, 119, 87), // #D97757 terra cotta (Anthropic)
            Agent::Codex => (0, 166, 126),       // #00A67E teal green (OpenAI)
            Agent::Grok => (229, 229, 229),      // xAI monochrome
            Agent::Kimi => (74, 120, 255),       // Kimi blue
            Agent::Qwen => (121, 93, 255),       // Qwen violet
            Agent::OpenCode => (59, 130, 246),   // #3B82F6 blue
            Agent::Pi => (236, 72, 153),         // #EC4899 pink
            Agent::OhMyPi => (249, 115, 22),     // #F97316 orange
            Agent::Kiro => (136, 69, 244),       // #8845F4 deep purple (AWS Kiro)
            Agent::CursorAgent => (245, 184, 65), // #F5B841 Cursor brand yellow
            Agent::Gemini => (66, 133, 244),     // #4285F4 Google blue
            Agent::Hermes => (168, 85, 247),     // #A855F7 purple (Nous Research)
            Agent::Yolop => (34, 197, 94),       // #22C55E green
            Agent::PrimeAgent => (99, 102, 241), // #6366F1 indigo
            Agent::Antigravity => (142, 68, 173), // #8E44AD purple (Antigravity)
            Agent::Muse => (8, 102, 255),        // #0866FF Meta blue
            Agent::Goose => (163, 230, 53),      // #A3E635 lime
            Agent::Copilot => (194, 151, 255),   // #C297FF Copilot violet
            Agent::Auggie => (6, 182, 212),      // #06B6D4 cyan
            Agent::Kilo => (248, 246, 117),      // #F8F675 Kilo yellow
            Agent::Cline => (244, 63, 94),       // #F43F5E rose
            Agent::Crush => (107, 80, 255),      // #6B50FF Charm purple
            Agent::Vibe => (250, 82, 15),        // #FA520F Mistral orange
            Agent::Droid => (217, 70, 239),      // #D946EF fuchsia
            Agent::Rovo => (24, 104, 219),       // #1868DB Atlassian blue
        }
    }

    pub fn all() -> &'static [Agent] {
        &[
            Agent::ClaudeCode,
            Agent::Codex,
            Agent::Grok,
            Agent::Kimi,
            Agent::Qwen,
            Agent::OpenCode,
            Agent::Pi,
            Agent::OhMyPi,
            Agent::Kiro,
            Agent::CursorAgent,
            Agent::Gemini,
            Agent::Hermes,
            Agent::Yolop,
            Agent::PrimeAgent,
            Agent::Antigravity,
            Agent::Muse,
            Agent::Goose,
            Agent::Copilot,
            Agent::Auggie,
            Agent::Kilo,
            Agent::Cline,
            Agent::Crush,
            Agent::Vibe,
            Agent::Droid,
            Agent::Rovo,
        ]
    }

    /// CLI executable name used for launching and detection.
    pub fn cli_name(&self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
            Agent::Kimi => "kimi",
            Agent::Qwen => "qwen",
            Agent::OpenCode => "opencode",
            Agent::Pi => "pi",
            Agent::OhMyPi => "omp",
            Agent::Kiro => "kiro-cli",
            Agent::CursorAgent => "cursor-agent",
            Agent::Gemini => "gemini",
            Agent::Hermes => "hermes",
            Agent::Yolop => "yolop",
            Agent::PrimeAgent => "prime-agent",
            Agent::Antigravity => "agy",
            Agent::Muse => "muse",
            Agent::Goose => "goose",
            Agent::Copilot => "copilot",
            Agent::Auggie => "auggie",
            Agent::Kilo => "kilo",
            Agent::Cline => "cline",
            Agent::Crush => "crush",
            Agent::Vibe => "vibe",
            Agent::Droid => "droid",
            Agent::Rovo => "rovo",
        }
    }

    /// Shell command to resume the most recent session.
    ///
    /// `session_id` is escaped for `shell` rather than wrapped in raw single
    /// quotes: session ids come from parsed on-disk files and are not
    /// guaranteed to be quote-free, so an unescaped id could break the
    /// generated command — or inject shell — once the wrapper `eval`s it.
    pub fn resume_cmd(&self, session_id: &str, shell: &CommandShell) -> String {
        self.resume_cmd_with_program(session_id, shell, &crate::config::agent_program(*self))
    }

    fn resume_cmd_with_program(
        &self,
        session_id: &str,
        shell: &CommandShell,
        program: &str,
    ) -> String {
        let mut args = self.resume_args(session_id);
        // Only the selected ID is data; the preceding words are static flags.
        let id = args.pop().expect("resume arguments always include an ID");
        let mut words = vec![shell.program(program, self.cli_name())];
        words.extend(args);
        words.push(shell.quote(&id));
        words.join(" ")
    }

    /// Exact argv shared by shell commands and structured resume plans.
    pub fn resume_args(&self, session_id: &str) -> Vec<String> {
        // Copilot's `--resume` takes an optional value; the attached form
        // can never be mistaken for a prompt. The whole word is quoted.
        if *self == Agent::Copilot {
            return vec![format!("--resume={session_id}")];
        }
        let prefix: &[&str] = match self {
            Agent::Codex | Agent::Muse => &["resume"],
            Agent::Kimi | Agent::Pi | Agent::Yolop | Agent::Auggie => &["--session"],
            Agent::OpenCode | Agent::Kilo | Agent::Crush => &["-s"],
            Agent::Kiro => &["chat", "--resume-id"],
            Agent::Rovo => &["run", "--restore"],
            Agent::Antigravity => &["--conversation"],
            Agent::Goose => &["session", "--resume", "--session-id"],
            Agent::Cline => &["--id"],
            _ => &["--resume"],
        };
        prefix
            .iter()
            .map(|arg| (*arg).to_string())
            .chain(std::iter::once(session_id.to_string()))
            .collect()
    }

    /// Whitelist UI mode labels; never parse caller-provided flags as argv.
    pub fn resume_mode_args(&self, mode: Option<&str>) -> Result<Vec<String>, String> {
        let label = mode.unwrap_or("default");
        let flags = self
            .resume_mode_options()
            .iter()
            .find_map(|(name, flags)| (*name == label).then_some(*flags))
            .ok_or_else(|| format!("unsupported mode {label:?} for {}", self.slug()))?;
        Ok(flags.split_ascii_whitespace().map(str::to_string).collect())
    }

    /// Permission/approval mode options for resuming a session with extra flags.
    pub fn resume_mode_options(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Agent::ClaudeCode => &[
                ("default", ""),
                ("acceptEdits", " --permission-mode acceptEdits"),
                ("plan (read-only)", " --permission-mode plan"),
                ("bypass permissions", " --dangerously-skip-permissions"),
            ],
            Agent::Codex => &[
                ("default", ""),
                ("workspace-write", " -a on-request -s workspace-write"),
                ("full-auto", " -a never -s workspace-write"),
                (
                    "bypass sandbox",
                    " --dangerously-bypass-approvals-and-sandbox",
                ),
            ],
            Agent::Gemini => &[
                ("default", ""),
                ("auto_edit", " --approval-mode auto_edit"),
                ("yolo (no approval)", " -y"),
                ("plan (read-only)", " --approval-mode plan"),
                ("sandbox", " -s"),
            ],
            Agent::Muse => &[
                ("default", ""),
                ("no approval (sandbox on)", " --disable-approval"),
                ("yolo (no sandbox)", " --yolo"),
            ],
            Agent::Kimi => &[
                ("default", ""),
                ("auto", " --auto"),
                ("plan (read-only)", " --plan"),
                ("yolo (no approval)", " --yolo"),
            ],
            Agent::Vibe => &[
                ("default", ""),
                ("accept-edits", " --approval-policy accept-edits"),
                ("smart-approve", " --approval-policy smart-approve"),
                ("auto-approve (yolo)", " --auto-approve"),
            ],
            Agent::Crush => &[
                ("default", ""),
                ("yolo (block dangerous)", " -y"),
                ("sysadmin (allow all)", " --sysadmin"),
            ],
            Agent::Cline => &[
                ("default", ""),
                ("plan", " --plan"),
                ("yolo (no approval)", " --yolo"),
            ],
            Agent::Kilo => &[
                ("default", ""),
                ("auto (approve non-denied)", " --auto"),
                ("yolo (no approval)", " --yolo"),
            ],
            Agent::Copilot => &[
                ("default", ""),
                ("allow all tools", " --allow-all-tools"),
                ("plan", " --mode plan"),
                ("autopilot", " --mode autopilot"),
                ("yolo (allow all)", " --allow-all"),
            ],
            Agent::Antigravity => &[
                ("default", ""),
                ("accept-edits", " --mode accept-edits"),
                ("plan (read-only)", " --mode plan"),
                ("bypass permissions", " --dangerously-skip-permissions"),
                ("sandbox", " --sandbox"),
            ],
            _ => &[("default", "")],
        }
    }

    /// Static command spelling, before executable resolution.
    pub fn new_session_cmd(&self) -> &'static str {
        match self {
            Agent::Kiro => "kiro-cli chat",
            Agent::Goose => "goose session",
            Agent::Rovo => "rovo run",
            _ => self.cli_name(),
        }
    }

    /// Freeze the selected executable before a shell command changes cwd.
    pub fn new_session_command(&self, shell: &CommandShell) -> String {
        let program = shell.program(&crate::config::agent_program(*self), self.cli_name());
        let suffix = self
            .new_session_cmd()
            .strip_prefix(self.cli_name())
            .expect("static executable prefix");
        format!("{program}{suffix}")
    }

    /// Stable lowercase identifier used in settings and CLI filters.
    pub fn slug(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "claude",
            Agent::Codex => "codex",
            Agent::Grok => "grok",
            Agent::Kimi => "kimi",
            Agent::Qwen => "qwen",
            Agent::OpenCode => "opencode",
            Agent::Pi => "pi",
            Agent::OhMyPi => "oh-my-pi",
            Agent::Kiro => "kiro",
            Agent::CursorAgent => "cursor",
            Agent::Gemini => "gemini",
            Agent::Hermes => "hermes",
            Agent::Yolop => "yolop",
            Agent::PrimeAgent => "prime-agent",
            Agent::Antigravity => "antigravity",
            Agent::Muse => "muse",
            Agent::Goose => "goose",
            Agent::Copilot => "copilot",
            Agent::Auggie => "auggie",
            Agent::Kilo => "kilo",
            Agent::Cline => "cline",
            Agent::Crush => "crush",
            Agent::Vibe => "vibe",
            Agent::Droid => "droid",
            Agent::Rovo => "rovo",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        let normalized = name.trim().to_ascii_lowercase().replace([' ', '_'], "-");
        match normalized.as_str() {
            "claude" | "claude-code" => Some(Agent::ClaudeCode),
            "codex" => Some(Agent::Codex),
            "grok" | "grok-build" | "xai" | "xai-grok" => Some(Agent::Grok),
            "kimi" | "kimi-code" | "kimi-cli" => Some(Agent::Kimi),
            "qwen" | "qwen-code" => Some(Agent::Qwen),
            "opencode" | "open-code" => Some(Agent::OpenCode),
            "pi" => Some(Agent::Pi),
            "omp" | "oh-my-pi" | "ohmypi" => Some(Agent::OhMyPi),
            "kiro" | "kiro-cli" => Some(Agent::Kiro),
            "cursor" | "cursor-cli" | "cursor-agent" => Some(Agent::CursorAgent),
            "gemini" => Some(Agent::Gemini),
            "hermes" => Some(Agent::Hermes),
            "yolop" => Some(Agent::Yolop),
            "prime" | "prime-agent" | "prime-intellect" => Some(Agent::PrimeAgent),
            "antigravity" | "agy" => Some(Agent::Antigravity),
            "muse" | "muse-code" => Some(Agent::Muse),
            "goose" | "goose-cli" | "block-goose" => Some(Agent::Goose),
            "copilot" | "copilot-cli" | "github-copilot" | "gh-copilot" => Some(Agent::Copilot),
            "auggie" | "augment" | "augment-code" => Some(Agent::Auggie),
            "kilo" | "kilo-code" | "kilocode" | "kilo-cli" => Some(Agent::Kilo),
            "cline" | "cline-cli" => Some(Agent::Cline),
            "crush" | "charm-crush" => Some(Agent::Crush),
            "vibe" | "mistral-vibe" | "mistral" => Some(Agent::Vibe),
            "droid" | "factory" | "factory-droid" => Some(Agent::Droid),
            "rovo" | "rovo-cli" => Some(Agent::Rovo),
            _ => None,
        }
    }

    pub fn supports_delete(self) -> bool {
        !matches!(
            self,
            Agent::Grok
                | Agent::Kimi
                | Agent::Qwen
                | Agent::Gemini
                | Agent::PrimeAgent
                | Agent::Antigravity
                | Agent::Muse
                | Agent::Goose
                | Agent::Copilot
                | Agent::Auggie
                | Agent::Kilo
                | Agent::Cline
                | Agent::Crush
                | Agent::Vibe
                | Agent::Droid
                | Agent::Rovo
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Time,
    Name,
    Agent,
}

impl SortMode {
    pub fn next(self) -> Self {
        match self {
            SortMode::Time => SortMode::Name,
            SortMode::Name => SortMode::Agent,
            SortMode::Agent => SortMode::Time,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            SortMode::Time => "time",
            SortMode::Name => "name",
            SortMode::Agent => "agent",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Session {
    pub agent: Agent,
    pub session_id: String,
    pub project_name: String,
    pub project_path: String,
    pub summaries: Vec<String>,
    pub timestamp: i64, // Unix ms
    pub git_branch: Option<String>,
    pub worktree: Option<String>,
    pub recap: Option<String>, // Claude Code away_summary, optionally prefixed with aiTitle
    /// Whether this is a top-level interactive session. Internal subagents and
    /// non-interactive exec runs remain discoverable but are hidden by default.
    pub interactive: bool,
}

impl Session {
    /// Short relative time without "ago": `now`, `3m`, `2h`, `5d`, `2w`, `1mo`
    pub fn relative_time_short(&self) -> String {
        if self.timestamp < 946_684_800_000 {
            return "unknown".to_string();
        }
        let now = crate::time::now_ms();
        let diff_secs = (now - self.timestamp) / 1000;
        if diff_secs < -300 {
            return "future".to_string();
        }
        if diff_secs < 0 {
            return "now".to_string();
        }
        let diff_secs = diff_secs as u64;
        match diff_secs {
            0..=59 => "now".to_string(),
            60..=3599 => format!("{}m", diff_secs / 60),
            3600..=86399 => format!("{}h", diff_secs / 3600),
            86400..=604799 => format!("{}d", diff_secs / 86400),
            604800..=2_629_799 => format!("{}w", diff_secs / 604800),
            _ => format!("{}mo", diff_secs / 2_629_800),
        }
    }

    /// Absolute date: `MM/DD` or `MM/DD/YY` if different year
    pub fn date_str(&self) -> String {
        if self.timestamp < 946_684_800_000 {
            return "—".to_string();
        }
        let local = crate::time::local_tz();
        crate::time::short_date(self.timestamp, crate::time::now_ms(), &local).unwrap_or_default()
    }

    /// Combined: `2h · 02/17`
    pub fn time_display(&self) -> String {
        format!("{} · {}", self.relative_time_short(), self.date_str())
    }

    pub fn display_path(&self) -> String {
        // cwd-independent agents (Hermes) leave project_path empty so resume
        // doesn't drag the user out of their current directory; surface that
        // visually instead of rendering an empty cell.
        if self.project_path.is_empty() {
            return "—".to_string();
        }
        if let Some(home) = dirs::home_dir()
            && let Ok(rest) = std::path::Path::new(&self.project_path).strip_prefix(&home)
        {
            let display = if rest.as_os_str().is_empty() {
                "~".to_string()
            } else {
                format!("~/{}", rest.to_string_lossy())
            };
            return crate::text::sanitize_terminal(&display);
        }
        crate::text::sanitize_terminal(&self.project_path)
    }

    pub fn identity(&self) -> SessionIdentity {
        SessionIdentity {
            agent: self.agent,
            session_id: self.session_id.clone(),
        }
    }

    pub fn settings_key(&self) -> String {
        format!("{}:{}", self.agent.slug(), self.session_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionIdentity {
    pub agent: Agent,
    pub session_id: String,
}

/// Deterministic total ordering for every non-fuzzy view.
pub fn compare_sessions(a: &Session, b: &Session, mode: SortMode) -> std::cmp::Ordering {
    let identity = || {
        a.agent
            .cmp(&b.agent)
            .then_with(|| a.project_path.cmp(&b.project_path))
            .then_with(|| a.session_id.cmp(&b.session_id))
    };
    match mode {
        SortMode::Time => b.timestamp.cmp(&a.timestamp).then_with(identity),
        SortMode::Name => compare_lowercase(&a.project_name, &b.project_name)
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(identity),
        SortMode::Agent => a
            .agent
            .cmp(&b.agent)
            .then_with(|| b.timestamp.cmp(&a.timestamp))
            .then_with(identity),
    }
}

fn compare_lowercase(a: &str, b: &str) -> std::cmp::Ordering {
    let mut a = a.chars().flat_map(char::to_lowercase);
    let mut b = b.chars().flat_map(char::to_lowercase);
    loop {
        match (a.next(), b.next()) {
            (Some(left), Some(right)) => match left.cmp(&right) {
                std::cmp::Ordering::Equal => {}
                ordering => return ordering,
            },
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (None, None) => return std::cmp::Ordering::Equal,
        }
    }
}

/// Clamp scanner timestamps to a plausible activity range. A corrupt future
/// timestamp must not pin a session to the top or be rendered deceptively as
/// `now`; callers provide their best durable fallback (often file mtime).
pub fn normalize_timestamp(candidate: i64, fallback: i64) -> i64 {
    const MIN_VALID_MS: i64 = 946_684_800_000; // 2000-01-01
    const FUTURE_SKEW_MS: i64 = 5 * 60 * 1000;
    let now = crate::time::now_ms();
    let valid =
        |timestamp: i64| (MIN_VALID_MS..=now.saturating_add(FUTURE_SKEW_MS)).contains(&timestamp);
    if valid(candidate) {
        candidate
    } else if valid(fallback) {
        fallback
    } else {
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Resume,
    NewSession,
    Open,
    Cd,
    Pin,
    Delete,
}

impl Action {
    pub const MENU: [Action; 6] = [
        Action::Resume,
        Action::NewSession,
        Action::Open,
        Action::Cd,
        Action::Pin,
        Action::Delete,
    ];
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Action::Resume => write!(f, "Resume Session"),
            Action::NewSession => write!(f, "New Session"),
            Action::Open => write!(f, "Open in Editor"),
            Action::Cd => write!(f, "Go to Directory"),
            Action::Pin => write!(f, "Pin Session"),
            Action::Delete => write!(f, "Delete Session"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_resume_id_rejects_options_and_unicode_controls() {
        for id in [
            "",
            "-",
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-skip-permissions",
            "id\0tail",
            "id\ntail",
            "id\rtail",
            "id\ttail",
            "id\u{7f}tail",
            "id\u{85}tail",
            "id\u{9f}tail",
        ] {
            assert!(!valid_resume_id(id), "accepted unsafe ID: {id:?}");
        }
    }

    #[test]
    fn valid_resume_id_preserves_quotes_spaces_and_metacharacters() {
        for id in [
            "a'b; $(echo nope)",
            "session with spaces",
            " -literal",
            " ",
            "\u{c138}\u{c158}-id",
        ] {
            assert!(valid_resume_id(id), "rejected literal ID: {id:?}");
            assert_eq!(Agent::Codex.resume_args(id), ["resume", id]);
        }
    }

    #[test]
    fn valid_resume_id_limits_bytes_not_characters() {
        assert!(valid_resume_id(&"a".repeat(1024)));
        assert!(!valid_resume_id(&"a".repeat(1025)));
        let multibyte = "\u{e9}".repeat(512);
        assert!(valid_resume_id(&multibyte));
        assert!(!valid_resume_id(&format!("{multibyte}a")));
    }

    #[test]
    fn pi_resume_command_uses_selected_session_id() {
        assert_eq!(
            Agent::Pi.resume_cmd_with_program(
                "019e14f4-c9a5-76dc-b7b6-0613e602a620",
                &crate::shell::CommandShell::Posix,
                "pi"
            ),
            "pi --session '019e14f4-c9a5-76dc-b7b6-0613e602a620'"
        );
    }

    #[test]
    fn resume_cmd_escapes_session_id() {
        // A session id containing a single quote must not break out of the
        // quoted argument (broken command) or inject shell.
        assert_eq!(
            Agent::ClaudeCode.resume_cmd_with_program(
                "a'b",
                &crate::shell::CommandShell::Posix,
                "claude"
            ),
            r#"claude --resume 'a'\''b'"#
        );
        // PowerShell doubles the embedded quote instead of `'\''`.
        assert_eq!(
            Agent::ClaudeCode.resume_cmd_with_program(
                "a'b",
                &crate::shell::CommandShell::PowerShell,
                "claude"
            ),
            "claude --resume 'a''b'"
        );
    }

    #[test]
    fn yolop_resume_command_uses_selected_session_id() {
        assert_eq!(
            Agent::Yolop.resume_cmd_with_program(
                "session_019e3db018a17450aba5407af5777237",
                &crate::shell::CommandShell::Posix,
                "yolop"
            ),
            "yolop --session 'session_019e3db018a17450aba5407af5777237'"
        );
    }

    #[test]
    fn kiro_and_prime_resume_commands_keep_the_selected_id() {
        let shell = CommandShell::Posix;
        assert_eq!(
            Agent::Kiro.resume_cmd_with_program("older-session", &shell, "kiro-cli"),
            "kiro-cli chat --resume-id 'older-session'"
        );
        assert_eq!(
            Agent::PrimeAgent.resume_cmd_with_program("prime-session", &shell, "prime-agent"),
            "prime-agent --resume 'prime-session'"
        );
    }

    #[test]
    fn grok_kimi_and_qwen_resume_commands_keep_the_selected_id() {
        let shell = CommandShell::Posix;
        assert_eq!(
            Agent::Grok.resume_cmd_with_program("grok-session", &shell, "grok"),
            "grok --resume 'grok-session'"
        );
        assert_eq!(
            Agent::Kimi.resume_cmd_with_program("kimi-session", &shell, "kimi"),
            "kimi --session 'kimi-session'"
        );
        assert_eq!(
            Agent::Qwen.resume_cmd_with_program("qwen-session", &shell, "qwen"),
            "qwen --resume 'qwen-session'"
        );
        assert!(!Agent::Grok.supports_delete());
        assert!(!Agent::Kimi.supports_delete());
        assert!(!Agent::Qwen.supports_delete());
        assert!(!Agent::PrimeAgent.supports_delete());
        assert!(!Agent::Antigravity.supports_delete());
        assert!(Agent::Codex.supports_delete());
    }

    #[test]
    fn oh_my_pi_resume_command_uses_selected_session_id() {
        assert_eq!(
            Agent::OhMyPi.resume_cmd_with_program(
                "019e14f4-c9a5-76dc-b7b6-0613e602a620",
                &crate::shell::CommandShell::Posix,
                "omp"
            ),
            "omp --resume '019e14f4-c9a5-76dc-b7b6-0613e602a620'"
        );
    }

    #[test]
    fn rovo_runs_the_standalone_cli_and_quotes_the_selected_id() {
        assert_eq!(Agent::parse("Rovo CLI"), Some(Agent::Rovo));
        assert_eq!(Agent::Rovo.new_session_cmd(), "rovo run");
        assert_eq!(
            Agent::Rovo.resume_cmd_with_program("a'b", &CommandShell::Posix, "rovo"),
            r#"rovo run --restore 'a'\''b'"#
        );
        assert_eq!(
            Agent::Rovo.resume_cmd_with_program("a'b", &CommandShell::PowerShell, "rovo"),
            "rovo run --restore 'a''b'"
        );
    }

    #[test]
    fn muse_resume_uses_subcommand_and_native_modes() {
        assert_eq!(
            Agent::Muse.resume_cmd_with_program("session'quoted", &CommandShell::Posix, "muse"),
            "muse resume 'session'\\''quoted'"
        );
        assert_eq!(
            Agent::Muse.resume_args("session-id"),
            ["resume", "session-id"]
        );
        assert_eq!(Agent::parse("Muse Code"), Some(Agent::Muse));
        assert_eq!(Agent::parse("muse"), Some(Agent::Muse));
        assert!(Agent::all().contains(&Agent::Muse));
        assert_eq!(Agent::Muse.new_session_cmd(), "muse");
        assert!(!Agent::Muse.supports_delete());
        assert_eq!(
            Agent::Muse
                .resume_mode_args(Some("no approval (sandbox on)"))
                .unwrap(),
            ["--disable-approval"]
        );
    }

    #[test]
    fn goose_resume_targets_the_session_id_and_starts_interactive_sessions() {
        let shell = CommandShell::Posix;
        assert_eq!(
            Agent::Goose.resume_cmd_with_program("20261218_3'x", &shell, "goose"),
            "goose session --resume --session-id '20261218_3'\\''x'"
        );
        assert_eq!(
            Agent::Goose.resume_args("20261218_3"),
            ["session", "--resume", "--session-id", "20261218_3"]
        );
        assert_eq!(Agent::Goose.new_session_cmd(), "goose session");
        assert_eq!(Agent::parse("goose"), Some(Agent::Goose));
        assert_eq!(Agent::Goose.slug(), "goose");
        assert!(Agent::all().contains(&Agent::Goose));
        assert!(!Agent::Goose.supports_delete());
        assert_eq!(Agent::Goose.resume_mode_options(), [("default", "")]);
    }

    #[test]
    fn copilot_resume_attaches_the_id_and_quotes_the_whole_word() {
        assert_eq!(
            Agent::Copilot.resume_cmd_with_program("abc'd", &CommandShell::Posix, "copilot"),
            "copilot '--resume=abc'\\''d'"
        );
        assert_eq!(
            Agent::Copilot.resume_cmd_with_program("abc", &CommandShell::PowerShell, "copilot"),
            "copilot '--resume=abc'"
        );
        assert_eq!(Agent::Copilot.resume_args("abc"), ["--resume=abc"]);
        assert_eq!(
            Agent::Copilot.resume_mode_args(Some("plan")).unwrap(),
            ["--mode", "plan"]
        );
        assert_eq!(Agent::parse("github-copilot"), Some(Agent::Copilot));
        assert_eq!(Agent::Copilot.new_session_cmd(), "copilot");
        assert!(!Agent::Copilot.supports_delete());
    }

    #[test]
    fn auggie_resumes_by_session_flag_not_the_picker() {
        assert_eq!(
            Agent::Auggie.resume_cmd_with_program("id'1", &CommandShell::Posix, "auggie"),
            "auggie --session 'id'\\''1'"
        );
        assert_eq!(Agent::parse("augment"), Some(Agent::Auggie));
        assert_eq!(Agent::Auggie.new_session_cmd(), "auggie");
        assert!(!Agent::Auggie.supports_delete());
    }

    #[test]
    fn kilo_resumes_like_opencode_with_its_own_binary() {
        assert_eq!(
            Agent::Kilo.resume_cmd_with_program("ses_1'x", &CommandShell::Posix, "kilo"),
            "kilo -s 'ses_1'\\''x'"
        );
        assert_eq!(
            Agent::Kilo
                .resume_mode_args(Some("yolo (no approval)"))
                .unwrap(),
            ["--yolo"]
        );
        assert_eq!(Agent::parse("Kilo Code"), Some(Agent::Kilo));
        assert_eq!(Agent::Kilo.new_session_cmd(), "kilo");
        assert!(!Agent::Kilo.supports_delete());
        assert!(Agent::OpenCode.supports_delete());
    }

    #[test]
    fn cline_resumes_by_id_flag() {
        assert_eq!(
            Agent::Cline.resume_cmd_with_program(
                "1797585164000_ab'c",
                &CommandShell::Posix,
                "cline"
            ),
            "cline --id '1797585164000_ab'\\''c'"
        );
        assert_eq!(
            Agent::Cline.resume_mode_args(Some("plan")).unwrap(),
            ["--plan"]
        );
        assert_eq!(Agent::parse("cline"), Some(Agent::Cline));
        assert!(!Agent::Cline.supports_delete());
    }

    #[test]
    fn crush_resumes_with_session_flag() {
        assert_eq!(
            Agent::Crush.resume_cmd_with_program("a'b", &CommandShell::Posix, "crush"),
            "crush -s 'a'\\''b'"
        );
        assert_eq!(
            Agent::Crush
                .resume_mode_args(Some("sysadmin (allow all)"))
                .unwrap(),
            ["--sysadmin"]
        );
        assert_eq!(Agent::parse("crush"), Some(Agent::Crush));
        assert!(!Agent::Crush.supports_delete());
    }

    #[test]
    fn vibe_resumes_with_resume_flag_and_approval_policies() {
        assert_eq!(
            Agent::Vibe.resume_cmd_with_program("3f2a'9c", &CommandShell::Posix, "vibe"),
            "vibe --resume '3f2a'\\''9c'"
        );
        assert_eq!(
            Agent::Vibe.resume_mode_args(Some("accept-edits")).unwrap(),
            ["--approval-policy", "accept-edits"]
        );
        assert_eq!(Agent::parse("Mistral Vibe"), Some(Agent::Vibe));
        assert!(!Agent::Vibe.supports_delete());
    }

    #[test]
    fn droid_resumes_with_resume_flag() {
        assert_eq!(
            Agent::Droid.resume_cmd_with_program("0c9e'1", &CommandShell::Posix, "droid"),
            "droid --resume '0c9e'\\''1'"
        );
        assert_eq!(Agent::parse("factory-droid"), Some(Agent::Droid));
        assert_eq!(Agent::Droid.new_session_cmd(), "droid");
        assert!(!Agent::Droid.supports_delete());
    }

    #[test]
    fn antigravity_resume_command_uses_conversation_flag() {
        assert_eq!(
            Agent::Antigravity.resume_cmd_with_program(
                "c96a140c-d4c0-4996-9b9b-03a0468b1fcc",
                &crate::shell::CommandShell::Posix,
                "agy"
            ),
            "agy --conversation 'c96a140c-d4c0-4996-9b9b-03a0468b1fcc'"
        );
        assert_eq!(Agent::parse("agy"), Some(Agent::Antigravity));
        assert_eq!(Agent::parse("antigravity"), Some(Agent::Antigravity));
        assert_eq!(Agent::Antigravity.slug(), "antigravity");
        assert_eq!(Agent::Antigravity.cli_name(), "agy");
    }

    #[test]
    fn time_sort_has_a_deterministic_identity_tie_breaker() {
        let make = |agent, id: &str| Session {
            agent,
            session_id: id.into(),
            project_name: "project".into(),
            project_path: "/tmp/project".into(),
            summaries: Vec::new(),
            timestamp: 1_800_000_000_000,
            git_branch: None,
            worktree: None,
            recap: None,
            interactive: true,
        };
        let mut sessions = [
            make(Agent::Codex, "b"),
            make(Agent::ClaudeCode, "z"),
            make(Agent::Codex, "a"),
        ];
        sessions.sort_by(|a, b| compare_sessions(a, b, SortMode::Time));
        let identities: Vec<_> = sessions
            .iter()
            .map(|session| (session.agent, session.session_id.as_str()))
            .collect();
        assert_eq!(
            identities,
            [
                (Agent::ClaudeCode, "z"),
                (Agent::Codex, "a"),
                (Agent::Codex, "b")
            ]
        );
    }

    #[test]
    fn display_path_does_not_tilde_a_home_name_sibling() {
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let session = Session {
            agent: Agent::Codex,
            session_id: "id".into(),
            project_name: "project".into(),
            project_path: format!("{}2/repo", home.display()),
            summaries: Vec::new(),
            timestamp: 0,
            git_branch: None,
            worktree: None,
            recap: None,
            interactive: true,
        };
        assert_eq!(session.display_path(), format!("{}2/repo", home.display()));
    }

    #[test]
    fn invalid_and_future_times_are_visible_not_disguised_as_now() {
        let make = |timestamp| Session {
            agent: Agent::Codex,
            session_id: "id".into(),
            project_name: "p".into(),
            project_path: "/p".into(),
            summaries: Vec::new(),
            timestamp,
            git_branch: None,
            worktree: None,
            recap: None,
            interactive: true,
        };
        assert_eq!(make(0).relative_time_short(), "unknown");
        assert_eq!(
            make(crate::time::now_ms() + 10 * 60_000).relative_time_short(),
            "future"
        );
    }
}
