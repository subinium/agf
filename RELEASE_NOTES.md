# agf 0.19.1

Closes the two gaps 0.19.0 left in session list freshness.

- **Windows.** An edit or a replaced file that keeps the size and restores the
  modification time is now noticed. The cache fingerprint includes the change
  time NTFS keeps for each file, as 0.19.0 did on Unix. File systems without
  change times, such as FAT, still rely on size and modification time.
- **Cursor.** Sessions whose project folder was missing during a scan, for
  example on an unmounted drive, reappear once the folder is back. Before, they
  stayed hidden until some Cursor file changed.

See the [0.19.0 release](https://github.com/subinium/agf/releases/tag/v0.19.0)
for the other fixes to stale session lists.

## Install

```sh
cargo install agf --locked
brew install subinium/tap/agf
```
