//! When a file's data or metadata last changed, as kept by the filesystem.
//!
//! Tools that put a file's old modification time back do not restore this one,
//! so it exposes an edit that also kept the file's size.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::Metadata;
use std::path::Path;

pub(crate) use platform::{change_time, listed};

#[cfg(unix)]
mod platform {
    use super::*;

    /// Nothing to list: the `stat` already taken has every change time.
    pub(crate) fn listed(_dir: &Path) -> HashMap<OsString, i64> {
        HashMap::new()
    }

    pub(crate) fn change_time(
        _path: &Path,
        metadata: &Metadata,
        _listed: Option<i64>,
    ) -> Option<(i64, i64)> {
        use std::os::unix::fs::MetadataExt;
        Some((metadata.ctime(), metadata.ctime_nsec()))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::mem::offset_of;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FULL_DIR_INFO, FILE_INFO_BY_HANDLE_CLASS,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FileBasicInfo, FileFullDirectoryInfo,
        GetFileInformationByHandleEx,
    };

    /// Change times of `dir`'s entries by file name, from one directory
    /// listing. Opening each file instead costs about 40 µs apiece, which
    /// made fingerprinting a large store several times slower. Entries missing
    /// here (a listing that failed) are opened by [`change_time`].
    pub(crate) fn listed(dir: &Path) -> HashMap<OsString, i64> {
        let mut times = HashMap::new();
        let Ok(dir) = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            // Required to open a directory.
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
        else {
            return times;
        };
        // 64 KiB of `u64`, for the 8-byte alignment the records need.
        let mut buffer = vec![0u64; 8 * 1024];
        // Each call continues where the last one stopped, and fails at the end.
        while query(&dir, FileFullDirectoryInfo, &mut buffer) {
            let base = buffer.as_ptr().cast::<u8>();
            let mut offset = 0;
            loop {
                // SAFETY: a successful call fills the buffer with a chain of
                // aligned `FILE_FULL_DIR_INFO` records, each followed by
                // `FileNameLength` bytes of UTF-16 name inside the buffer.
                // `offset` only takes values the chain itself gives. Fields are
                // read through a raw pointer because the last record may end
                // before `size_of::<FILE_FULL_DIR_INFO>()`.
                let (name, time, next) = unsafe {
                    let record = base.add(offset).cast::<FILE_FULL_DIR_INFO>();
                    let name = std::slice::from_raw_parts(
                        base.add(offset + offset_of!(FILE_FULL_DIR_INFO, FileName))
                            .cast::<u16>(),
                        (*record).FileNameLength as usize / 2,
                    );
                    (
                        OsString::from_wide(name),
                        (*record).ChangeTime,
                        (*record).NextEntryOffset as usize,
                    )
                };
                times.insert(name, time);
                if next == 0 {
                    break;
                }
                offset += next;
            }
        }
        times
    }

    /// `listed` when the directory listing had it, else asked of the file
    /// itself. Opening for attributes alone neither reads the file nor
    /// conflicts with a process using it. `None` when it cannot be opened.
    pub(crate) fn change_time(
        path: &Path,
        _metadata: &Metadata,
        listed: Option<i64>,
    ) -> Option<(i64, i64)> {
        if let Some(time) = listed {
            return Some((time, 0));
        }
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .open(path)
            .ok()?;
        let mut info = [FILE_BASIC_INFO::default()];
        query(&file, FileBasicInfo, &mut info).then_some((info[0].ChangeTime, 0))
    }

    /// Fill `buffer` with the `class` information of `file`. `T` must be plain
    /// integers, valid for any bytes the call writes.
    fn query<T: Copy>(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, buffer: &mut [T]) -> bool {
        // SAFETY: `file` keeps the handle open for the call, which writes at
        // most the given size into the exclusively borrowed buffer.
        unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                class,
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer) as u32,
            ) != 0
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod platform {
    use super::*;

    pub(crate) fn listed(_dir: &Path) -> HashMap<OsString, i64> {
        HashMap::new()
    }

    pub(crate) fn change_time(
        _path: &Path,
        _metadata: &Metadata,
        _listed: Option<i64>,
    ) -> Option<(i64, i64)> {
        None
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn one_listing_has_the_change_time_of_every_file() {
        let dir = crate::scanner::store_util::test_support::TempDir::new("change-time");
        // More records than one buffer holds, with names of varying length and
        // beyond ASCII, so a record read at the wrong offset shows up.
        for i in 0..1200 {
            let name = format!("{i}-세션-😀-{}.jsonl", "x".repeat(i % 60));
            fs::write(dir.path().join(name), b"{}").unwrap();
        }
        let times = listed(dir.path());
        for entry in fs::read_dir(dir.path()).unwrap() {
            let entry = entry.unwrap();
            let metadata = entry.metadata().unwrap();
            let time = times.get(&entry.file_name()).copied();
            assert!(time.is_some_and(|time| time > 0), "{entry:?}");
            assert_eq!(
                change_time(&entry.path(), &metadata, time),
                change_time(&entry.path(), &metadata, None),
                "{entry:?}"
            );
        }
        assert!(listed(&dir.path().join("absent")).is_empty());
    }
}
