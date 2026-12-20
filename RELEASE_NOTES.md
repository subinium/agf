# agf 0.18.1

Adds Rovo CLI, the 25th agent, fixes a command injection in the fish shell
wrapper, and updates SuperLightTUI. fish users should upgrade.

## Security: fish wrapper

Resuming a session from fish could run commands hidden in the session's
project path. The fish wrapper evals the command agf writes, quoted for POSIX
shells, and fish reads `\'` as an escaped quote even inside single quotes. A
directory named like `x\'; cmd; #`, recorded as a session's working directory,
therefore ended the quote and ran `cmd`. agf now writes backslashes outside the
quotes, which reads the same in fish and in POSIX shells. bash, zsh and
PowerShell were not affected.

## Rovo CLI

- `agf --agent rovo` (and the TUI, JSON CLI and MCP server) lists sessions of
  Atlassian's standalone Rovo CLI from `~/.rovo/sessions` by title and
  workspace, and resumes one with `rovo run --restore <id>` in the workspace it
  was recorded in.
- Only each session's small `metadata.json` is read. The conversation snapshot
  is checked for presence and modification time and never opened.
- Deletion stays with Rovo CLI. Legacy `~/.rovodev` stores from
  `acli rovodev` are not scanned.

Thanks to @sraizada42 for the contribution (#101).

## SuperLightTUI 0.27.1

- An unchanged frame writes nothing to the terminal.
- A `kill -TSTP` sent from outside suspends cleanly between frames.

## Install

```sh
cargo install agf --locked
brew install subinium/tap/agf
```

The full 0.18.0 notes, including everything since 0.15.1, are on the
[0.18.0 release](https://github.com/subinium/agf/releases/tag/v0.18.0).
