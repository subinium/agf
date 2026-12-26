# agf 0.19.0

Fixes cases where the session list kept showing old data after something had
changed, and one where the cache was never used.

## Session list freshness

- **Edits that restore the modification time.** On Unix, an in-place edit that
  kept a file's size and put its old modification time back went unnoticed. The
  cache fingerprint now includes each file's change time, at no extra I/O.
  Thanks to @sraizada42 for finding and fixing this (#103).
- **Claude Code branches.** Rows show the branch each project is on now. After
  a checkout, the list kept the old branch until some Claude session changed.
- **Symlinked directories.** Claude Code, Gemini and Yolop sessions stored
  behind a symlinked directory now refresh when they change.
- **Cursor.** Chats whose `store.db` uses a write-ahead log are cached again
  instead of being rescanned on every launch.

The first launch after upgrading rescans every agent once, as with any upgrade.
On Unix, a metadata-only change to a session file, such as `chmod`, can cause
one extra rescan. An edit that also preserves the change time is still not
detected, and Windows does not use change times.

## Install

```sh
cargo install agf --locked
brew install subinium/tap/agf
```
