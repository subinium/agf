//! Atomic file replacement with explicit durability error reporting, and the
//! ways agf edits a file that other processes edit too ([`update`], [`append`]).

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Longest an agf process waits for another one's edit, which takes
/// milliseconds.
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// Held while editing a file agf processes share. The operating system
/// releases it when the process ends, however it ends. (On Unix a child being
/// spawned at that moment can hold it a little longer, until it execs.)
pub struct Lock {
    _file: Option<fs::File>,
}

/// Take the lock file at `path`, creating it if needed. It is never removed:
/// deleting a lock file lets two processes lock different files of one name.
///
/// Fails only when another process keeps the lock for [`LOCK_WAIT`]. Where the
/// filesystem has no locks (some network mounts) or the lock file cannot be
/// created, this returns without one instead of making agf unable to save.
pub fn lock(path: &Path) -> io::Result<Lock> {
    lock_within(path, LOCK_WAIT)
}

fn lock_within(path: &Path, wait: Duration) -> io::Result<Lock> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut options = fs::OpenOptions::new();
    let Ok(file) = options.create(true).truncate(false).write(true).open(path) else {
        return Ok(Lock { _file: None });
    };
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Lock { _file: Some(file) }),
            Err(fs::TryLockError::Error(_)) => return Ok(Lock { _file: None }),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "another agf process is still writing",
                ));
            }
        }
    }
}

/// Edit the text file at `path` without losing anyone else's change.
///
/// `edit` gets the current text (`None` when the file does not exist) and
/// returns the new text, or `None` to leave the file alone. Returns whether
/// the file was written.
///
/// agf processes take turns through the lock at `lock_path`. Other programs,
/// such as an editor, know nothing about that lock, so the file is read again
/// right before it is replaced, and if it changed `edit` runs again on the new
/// text. Only a write that lands between that read and the rename can still be
/// lost; to add to a file without even that gap, use [`append`]. Always derive
/// the result from the text passed in, not from an earlier read.
pub fn update(
    path: &Path,
    lock_path: &Path,
    mut edit: impl FnMut(Option<&str>) -> io::Result<Option<String>>,
) -> io::Result<bool> {
    const ATTEMPTS: usize = 5;
    let _lock = lock(lock_path)?;
    for _ in 0..ATTEMPTS {
        let before = read_optional(path)?;
        let Some(after) = edit(before.as_deref())? else {
            return Ok(false);
        };
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }
        let unchanged = || Ok(read_optional(path)? == before);
        if replace_if(path, |out| out.write_all(after.as_bytes()), unchanged)? {
            return Ok(true);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::ResourceBusy,
        "another program keeps changing the file",
    ))
}

/// Append text to the text file at `path`, creating it if needed.
///
/// `text` gets the current content and returns what to append, or `None` to
/// leave the file alone. Returns whether anything was appended.
///
/// Nothing is replaced, so a line another program appends at the same moment
/// survives, and so do the file's permissions, links and attributes. agf
/// processes take turns through the lock at `lock_path`.
pub fn append(
    path: &Path,
    lock_path: &Path,
    text: impl FnOnce(&str) -> Option<String>,
) -> io::Result<bool> {
    let _lock = lock(lock_path)?;
    // Refuses a file that is not UTF-8, such as a UTF-16 PowerShell profile,
    // which UTF-8 text at its end would corrupt.
    let Some(text) = text(&read_optional(path)?.unwrap_or_default()) else {
        return Ok(false);
    };
    if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)?;
    let length = file.metadata()?.len();
    let written = file.write_all(text.as_bytes());
    if let Err(error) = written.and_then(|()| file.sync_all()) {
        // A full disk must not leave half a line in a shell startup file.
        // (Windows cannot truncate through an append handle.)
        let _ = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.set_len(length));
        return Err(error);
    }
    Ok(true)
}

fn read_optional(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Replace `path` atomically: a sibling temp file is written and synced to
/// disk, then renamed over the destination. On Unix, the containing directory
/// is synced after the rename; an error there is reported even though the new
/// contents may already be visible at the destination.
/// Other platforms use their native rename semantics; this does not promise
/// Windows crash durability or atomic replacement in every sharing mode.
///
/// A plain `fs::write` truncates the destination first, so an interruption
/// (crash, power loss, ENOSPC) between the truncate and the last byte leaves a
/// half-written file and no original to fall back on. `rename(2)` is atomic
/// within a filesystem, so a concurrent reader sees either the old file or the
/// complete new one, never a torn prefix.
///
/// `write` streams into a buffered writer on the temp file, so a large
/// serialized value never has to exist in memory as one byte string. To edit
/// a file others also change, use [`update`].
pub fn write_atomic_with(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> io::Result<()> {
    replace_if(path, write, || Ok(true)).map(|_| ())
}

/// Write the replacement, then put it in place only if `still_valid` agrees.
/// Asking after the slow part (writing and syncing) leaves just the rename
/// between the answer and the replacement.
fn replace_if(
    path: &Path,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    still_valid: impl FnOnce() -> io::Result<bool>,
) -> io::Result<bool> {
    let destination = resolve_symlink_target(path)?;
    let permissions = match fs::metadata(&destination) {
        Ok(metadata) => Some(metadata.permissions()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    let (tmp, mut file) = create_unique_temp(&destination)?;
    let write_result = (|| {
        let mut buffered = io::BufWriter::with_capacity(64 * 1024, &mut file);
        write(&mut buffered)?;
        buffered.flush()?;
        drop(buffered);
        // Preserve restrictive permissions before syncing the replacement.
        if let Some(permissions) = permissions {
            file.set_permissions(permissions)?;
        }
        file.sync_all()
    })();
    if let Err(error) = write_result {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    drop(file);

    let replaced = still_valid().and_then(|valid| {
        if valid {
            fs::rename(&tmp, &destination)?;
        }
        Ok(valid)
    });
    if !matches!(replaced, Ok(true)) {
        let _ = fs::remove_file(&tmp);
        return replaced;
    }
    sync_parent(&destination)?;
    Ok(true)
}

fn sync_parent(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        let parent = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::File::open(parent)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| {
                io::Error::new(
                    error.kind(),
                    format!(
                        "replacement completed, but syncing parent {} failed: {error}",
                        parent.display()
                    ),
                )
            })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Atomic rename replaces a directory entry, so renaming over a symlink would
/// destroy the link instead of updating its target. Resolve link chains first
/// (including relative dotfile-manager links) and create the sibling temp next
/// to the real destination.
fn resolve_symlink_target(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..40 {
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                let target = fs::read_link(&current)?;
                current = if target.is_absolute() {
                    target
                } else {
                    current
                        .parent()
                        .unwrap_or_else(|| Path::new("."))
                        .join(target)
                };
            }
            Ok(_) => return Ok(current),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "atomic-write symlink chain is too deep",
    ))
}

fn create_unique_temp(path: &Path) -> io::Result<(PathBuf, fs::File)> {
    static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?
        .to_string_lossy();
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());

    for _ in 0..128 {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed);
        let name = format!(".{file_name}.agf-tmp-{}-{id}", std::process::id());
        let tmp = parent.map_or_else(|| PathBuf::from(&name), |dir| dir.join(&name));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a unique atomic-write temporary file",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
        write_atomic_with(path, |out| out.write_all(contents))
    }

    fn temp_dir(name: &str) -> PathBuf {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "agf-fsx-{name}-{}-{stamp}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn a_lock_excludes_others_until_it_is_dropped() {
        let dir = temp_dir("lock");
        let path = dir.join("made/on demand.lock");
        let held = lock(&path).unwrap();
        let error = lock_within(&path, Duration::from_millis(30)).err().unwrap();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        drop(held);
        // Not `ZERO`: a child another test is spawning can still hold it.
        assert!(lock(&path).unwrap()._file.is_some());
        // Unable to lock is not unable to save.
        assert!(lock(&dir).unwrap()._file.is_none());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn update_starts_over_when_another_program_edits_the_file() {
        let dir = temp_dir("update-race");
        let (path, lock) = (dir.join("rc"), dir.join("lock"));
        fs::write(&path, "one\n").unwrap();
        let mut calls = 0;
        let written = update(&path, &lock, |current| {
            calls += 1;
            if calls == 1 {
                // An editor saves while agf prepares its change.
                fs::write(&path, "one\neditor\n")?;
            }
            Ok(Some(format!("{}agf\n", current.unwrap())))
        });
        assert!(written.unwrap());
        assert_eq!(calls, 2);
        assert_eq!(fs::read_to_string(&path).unwrap(), "one\neditor\nagf\n");

        // It gives up, leaving the other program's text, if that never stops.
        let mut n = 0;
        let error = update(&path, &lock, |_| {
            n += 1;
            fs::write(&path, format!("busy {n}"))?;
            Ok(Some("agf".into()))
        });
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::ResourceBusy);
        assert_eq!(fs::read_to_string(&path).unwrap(), format!("busy {n}"));

        let before = fs::metadata(&path).unwrap().modified().unwrap();
        assert!(!update(&path, &lock, |_| Ok(None)).unwrap());
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), before);
        let mut names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["lock", "rc"], "temporary files left behind");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn append_keeps_lines_other_programs_append_meanwhile() {
        let dir = temp_dir("append");
        let (path, lock) = (dir.join("new/rc"), dir.join("lock"));
        assert!(append(&path, &lock, |_| Some("one\n".into())).unwrap());
        // A program that opened the file before agf wrote, and writes after.
        let mut other = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let added = append(&path, &lock, |current| {
            assert_eq!(current, "one\n");
            other.write_all(b"two\n").unwrap();
            Some("agf\n".into())
        });
        assert!(added.unwrap());
        other.write_all(b"three\n").unwrap();
        let expected = "one\ntwo\nagf\nthree\n";
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);
        assert!(!append(&path, &lock, |_| None).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), expected);

        let utf16 = b"\xff\xfea\0\n\0";
        fs::write(&path, utf16).unwrap();
        let error = append(&path, &lock, |_| Some("agf\n".into())).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(fs::read(&path).unwrap(), utf16);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_replaces_existing_content() {
        let dir = temp_dir("replace");
        let path = dir.join("history.jsonl");
        fs::write(&path, b"old\n").unwrap();

        write_atomic(&path, b"new\n").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "new\n");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_with_streams_and_failed_writes_keep_the_original() {
        let dir = temp_dir("stream");
        let path = dir.join("sessions.json");
        write_atomic_with(&path, |out| {
            for chunk in ["{", "\"a\":1", "}"] {
                out.write_all(chunk.as_bytes())?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":1}");

        let failed = write_atomic_with(&path, |out| {
            out.write_all(b"partial")?;
            Err(io::Error::other("serializer failed"))
        });
        assert!(failed.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"a\":1}");
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".agf-tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_creates_missing_file_and_leaves_no_temp() {
        let dir = temp_dir("create");
        let path = dir.join("history.jsonl");

        write_atomic(&path, b"fresh\n").unwrap();

        assert_eq!(fs::read_to_string(&path).unwrap(), "fresh\n");
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .filter(|n| n.to_string_lossy().contains(".agf-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn write_atomic_reports_error_without_touching_destination() {
        let dir = temp_dir("failure");
        let path = dir.join("nested").join("history.jsonl");
        // Parent does not exist: the temp create fails, and crucially the
        // destination is never truncated on the way to that failure.
        assert!(write_atomic(&path, b"x").is_err());
        assert!(!path.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn concurrent_atomic_writers_do_not_share_a_temp_file() {
        let dir = temp_dir("concurrent");
        let path = dir.join("cache.json");
        let handles: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || write_atomic(&path, format!("writer-{i}").as_bytes()))
            })
            .collect();
        for handle in handles {
            handle.join().unwrap().unwrap();
        }
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.starts_with("writer-"));
        let leftovers = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().contains(".agf-tmp-"))
            .count();
        assert_eq!(leftovers, 0);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failed_rename_preserves_destination_and_cleans_temp() {
        let dir = temp_dir("rename");
        let destination = dir.join("directory");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("keep"), b"original").unwrap();
        assert!(write_atomic(&destination, b"replacement").is_err());
        assert_eq!(fs::read(destination.join("keep")).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[cfg(unix)]
    fn atomic_write_preserves_mode_and_parent_sync_errors_are_reported() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("durability");
        let path = dir.join("config.toml");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&path, b"new").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        sync_parent(&path).unwrap();
        let error = sync_parent(&dir.join("missing/file")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert!(error.to_string().contains("syncing parent"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    #[cfg(unix)]
    fn write_atomic_preserves_symlink_and_updates_target() {
        use std::os::unix::fs::symlink;

        let dir = temp_dir("symlink");
        let target_dir = dir.join("dotfiles");
        fs::create_dir_all(&target_dir).unwrap();
        let target = target_dir.join("zshrc");
        fs::write(&target, b"old\n").unwrap();
        let link = dir.join(".zshrc");
        symlink("dotfiles/zshrc", &link).unwrap();

        write_atomic(&link, b"new\n").unwrap();

        assert!(
            fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "new\n");
        let _ = fs::remove_dir_all(dir);
    }
}
