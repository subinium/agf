# agf 0.18.0

Find and resume sessions across 24 local coding agents. This release adds eight
agents, fixes noisy session summaries, makes large session lists fast, and
updates dependencies with security fixes. It also contains everything prepared
for 0.16.0 and 0.17.0, which were never published: the last published release
is 0.15.1, so if you are upgrading from it, read the sections further down too.

## Eight New Agents

- Goose, GitHub Copilot CLI, Augment Auggie, Kilo Code, Cline, Crush, Mistral
  Vibe and Factory Droid, in the TUI, the JSON CLI and the MCP server, each with
  its exact native resume command and, where the agent has them, its approval
  modes.
- Stores are read-only: SQLite databases are opened with `query_only` and can be
  read while the agent is writing them. Every documented storage override (for
  example `GOOSE_PATH_ROOT`, `COPILOT_HOME`, `KILO_DB`, `CLINE_DIR`, `VIBE_HOME`,
  `FACTORY_HOME_OVERRIDE`) is honored and passed on when resuming.
- Subagent, scheduled and archived sessions are non-interactive. Sessions an
  agent imported from another agent are skipped, so nothing is listed twice.
  Direct deletion is disabled for these agents.
- Copilot `-p`, `goose run` and `crush run` sessions carry no marker, so they
  are listed as interactive.

## Navigation

- Browse: PgUp/PgDn page through the list; Ctrl+Home/Ctrl+End jump to the first
  or last session. Home/End and Left/Right keep moving the search caret.
- Grouped view (Ctrl+G): Right expands a project, Left collapses it or returns
  to the project row.
- Menus and details: Left or Backspace goes back, Right selects. Menus wrap
  around at the ends.
- `agf watch`: Ctrl+P/N, PgUp/PgDn, Home/End and the mouse wheel.
- Footers, the F1 help screen and the README list the same keys.

## Cleaner Summaries

- Summaries show what you typed, not what the agent injected: Codex IDE context
  and `AGENTS.md` blocks, Claude Code slash-command wrappers and local-command
  output, and similar blocks from Cursor, Antigravity and Gemini are skipped.
- A command such as `/exit` labels a session only when it has nothing else.

## Speed And Memory

- With 100,000 sessions, an idle frame takes under 1 ms (was 14-20 ms), a
  keystroke about 42 ms (was 175 ms) and Backspace about 1.5 ms (was up to
  258 ms).
- On an 80,000-session store, a cold scan uses 97 MB instead of 221 MB and a
  warm start 72 MB instead of 194 MB. The session cache is no longer rewritten
  when nothing changed.
- Fewer dependencies: 34 fewer crates on Linux and macOS. `chrono`, which is
  no longer maintained, is replaced by `jiff`; `rayon` and the runtime `url`
  dependency are gone; `nucleo` is replaced by `nucleo-matcher`.

## Security And Requirements

- The bundled SQLite is updated to 3.54 (CVE-2026-119375: a crafted `-wal`
  file could make a query return uninitialized memory). agf reads other
  programs' databases, so this matters for it.
- On Windows, resume commands now quote session ids and paths that contain
  typographic single quotes (U+2018 to U+201B) safely; PowerShell treats them
  as `'`, so such a value could previously end the quoted string.
- `rmcp`, `serde_json` and `tokio` are updated past their published advisories.
  The MCP server now also accepts the stateless `2026-07-28` lifecycle; a
  request sent before `initialize` without its metadata gets an error instead
  of ending the server.
- Building from source now needs Rust 1.89 or newer (was 1.88), because the
  fixed SQLite ships with `rusqlite` 0.41 and later.
- SuperLightTUI is updated from 0.25 to 0.27.

## Muse Code (prepared as 0.17.0)

- Discover retained Muse Code sessions with `--agent muse` or `--agent muse-code`
  in the TUI, JSON CLI, and MCP server.
- Search bounded prompt previews, inspect the last response, and resume the
  exact session with `muse resume <id>`. Muse is also in the new-session menu.
- Honor `XDG_DATA_HOME`, including relative storage paths, when handing off to
  Muse from the recorded workspace. Offer native default, no-approval, and
  yolo launch modes through the existing picker.
- Read root session logs without modifying Muse's index or writer leases.
  Exclude nested subagent logs and keep direct deletion disabled.
- Verify the retained-log format against the official Muse Code 1.4.2 binary
  with an offline echo fixture. See [compatibility notes](docs/muse-code.md).

## Security Audit (0.17.0)

- Fix main-branch audit reporting with job-scoped `checks: write` permission.
  The failing run found no vulnerabilities, but could not report its warning
  because its GitHub token lacked permission to create a check run.
- Replace the yanked transitive dependency `yoke-derive` 0.8.3 with 0.8.4.

## Antigravity And Terminal Runtime (prepared as 0.16.0)

- Add Google Antigravity CLI discovery and exact `agy --conversation <id>`
  resume, building on @VirtoTran's contribution in #95. Thank you for the
  initial integration.
- Read bounded SQLite/transcript metadata without modifying agent stores.
  Preserve read failures, non-interactive filtering and exact session identity.
- Leave Antigravity direct deletion disabled because native cleanup also
  coordinates conversation artifacts and active-session state.

## UI And Navigation

- Align headers, menu columns and responsive footer keys. Keep Help, Settings
  and session details usable in compact terminals, including 20x8 views.
- Use F1 for Help, F2 for search scope, F3/F4 for summaries and Ctrl+L for
  details. Literal `?`, `[` and `]`, plus Left/Right, remain search input.
- Preserve input order around action transitions, reset user searches to the
  best match and prevent Escape from triggering a simultaneous confirmation.
- Agent-menu digits and Enter both open the permission picker. Native
  permission defaults and explicit confirmation requirements are unchanged.
- Distinguish scanning, empty results and provider failures; keep urgent action
  errors visible even in narrow views or during a concurrent refresh failure.

## Appearance And Color Roles

- Add persistent Auto, Dark and Light settings. Auto uses the startup
  `COLORFGBG` hint when available and otherwise selects Dark.
- Keep pointers, menu numbers, pins and selection surfaces neutral. Use agent
  colors only for agent names, cyan for search matches/footer keys, and
  semantic colors only for status messages and destructive actions.
- Maintain readable truecolor/256-color text and a conservative neutral
  fallback for 16-color terminals. NO_COLOR retains structural selection and
  status cues without emitting color codes.
- Apply the same policy to `agf watch`, separating selection from process status.

## Validation And Compatibility

- Keep the existing JSON/MCP schema and read-only provider-storage boundaries.
- Add regression coverage for color roles, Unicode, resizing, input order,
  read-only storage, exact native handoff and terminal cleanup.
- Validate debug/release behavior with isolated synthetic fixtures. Actual
  provider accounts and physical OS IME composition are not covered by these
  automated tests.

Install a published release with `cargo install agf --locked`, use the release
archives, or use `brew install subinium/tap/agf` once its formula is updated.
