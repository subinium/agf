# agf 0.19.2

Several agf windows, or agf and another program, can now change the same file
without losing each other's work.

- **Settings.** Saving in one window no longer undoes what another window saved,
  such as a pinned session. A save writes only what that window changed.
- **`agf setup`.** It appends its line instead of rewriting your shell startup
  file, so a line another program adds at the same moment is kept. Running it
  several times at once adds the line only once.
- **Session lists.** Every agent is scanned again at least once a day even when
  no change is visible. An edit the file system hides, for example on a FAT
  drive, no longer stays hidden indefinitely. A window left open no longer
  replaces newer cached sessions with its own older ones when it closes.
- **After a crash.** A crash while agf was writing its cache no longer blocks
  cache updates for the next five minutes.

Also updates SuperLightTUI to 0.27.2. The first launch after the update scans
every agent once.

## Install

```sh
cargo install agf --locked
brew install subinium/tap/agf
```
