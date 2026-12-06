//! File-system guards shared by result/output scanning code.
//!
//! The structured-output layer (`OutputRecord`, `ResultExtractor`) was
//! removed as dead code; what survives is the FIFO/special-file guard
//! (issue #713, pattern from #695/#706) used by the web crate's
//! checkpoint-status reader.

use std::path::Path;

// ---------------------------------------------------------------------------
// FIFO/special-file guard (issue #713, pattern from #695/#706)
// ---------------------------------------------------------------------------

/// `true` only for regular files: `File::open` on a writer-less FIFO blocks
/// forever, and sockets / devices have no meaningful content. All readers
/// below stat first instead of trusting `exists()`, which never blocks but
/// does not exclude special files.
pub fn is_regular_file(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file())
        .unwrap_or(false)
}

/// Like [`is_regular_file`], but a terminal SYMLINK is refused even when it
/// resolves to a regular file. The server's root-side readers use this
/// variant: the run workdir is tenant-writable, so following a planted
/// symlink would disclose the target's bytes to the run owner (issue #1520
/// third delta). The CLI's ordinary input handling keeps the following
/// [`is_regular_file`] semantics.
pub fn is_regular_file_nofollow(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|m| m.is_file() && !m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Open a file for reading WITHOUT following a terminal symlink and without
/// blocking on a raced FIFO (`O_NOFOLLOW | O_NONBLOCK` on unix; a plain
/// open elsewhere). Shared by the server's root-side readers and the
/// no-follow checkpoint loader.
#[cfg(unix)]
pub fn open_read_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)
}

#[cfg(not(unix))]
pub fn open_read_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

/// Read at most the newest `max_bytes` of a file, seeking to the tail first
/// so a multi-gigabyte log is never buffered whole (issue #710). When the
/// window starts mid-line the torn first line is dropped, so consumers only
/// ever see whole lines. A missing, unreadable, or non-regular file
/// (FIFO/socket/device — `File::open` would block on a writer-less FIFO,
/// #695 family) yields an empty string.
///
/// This is the shared bounded-tail reader behind the web crate's log
/// windows and the OPT-02 sidecar consumers' sibling helper; it lives here
/// so core and web share one implementation instead of retyping the
/// stat-first discipline.
pub fn read_tail_bounded(path: &Path, max_bytes: u64) -> String {
    read_tail_bounded_impl(path, max_bytes, false)
}

/// [`read_tail_bounded`] with a symlink-refusing gate and `O_NOFOLLOW`
/// open: the server's root-side readers use this variant because the run
/// workdir is tenant-writable (issue #1520 third delta). The CLI keeps the
/// following [`read_tail_bounded`].
pub fn read_tail_bounded_nofollow(path: &Path, max_bytes: u64) -> String {
    read_tail_bounded_impl(path, max_bytes, true)
}

fn read_tail_bounded_impl(path: &Path, max_bytes: u64, nofollow: bool) -> String {
    // Stat first: `exists()` never blocks but does not exclude special
    // files, and opening those can hang the request.
    let regular = if nofollow {
        is_regular_file_nofollow(path)
    } else {
        is_regular_file(path)
    };
    if !regular {
        return String::new();
    }
    let opened = if nofollow {
        open_read_nofollow(path)
    } else {
        std::fs::File::open(path)
    };
    let Ok(mut file) = opened else {
        return String::new();
    };
    let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let skip = file_len.saturating_sub(max_bytes);
    // Seek near the end first so we never read the whole file into memory.
    if skip > 0 && std::io::Seek::seek(&mut file, std::io::SeekFrom::Start(skip)).is_err() {
        return String::new();
    }
    let mut content = String::new();
    {
        use std::io::Read;
        if std::io::BufReader::new(file)
            .take(max_bytes)
            .read_to_string(&mut content)
            .is_err()
        {
            return String::new();
        }
    }
    // Drop the first line when we skipped into the middle of one.
    let start = if skip > 0 {
        content.find('\n').map(|i| i + 1).unwrap_or(content.len())
    } else {
        0
    };
    content[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_regular_file_rejects_directory() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_regular_file(&dir.path().join("missing.txt")));
        let file = dir.path().join("f.txt");
        std::fs::write(&file, b"x").unwrap();
        assert!(is_regular_file(&file));
        assert!(!is_regular_file(dir.path()));
    }

    /// The web's no-follow reader refuses a terminal symlink while the CLI
    /// variant keeps the historical following semantics (issue #1520 third
    /// delta).
    #[cfg(unix)]
    #[test]
    fn read_tail_bounded_nofollow_refuses_symlinks_while_default_follows() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("victim.txt");
        std::fs::write(&target, b"VICTIM-SECRET").unwrap();
        let link = dir.path().join("execution.log");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert_eq!(read_tail_bounded_nofollow(&link, 1024), "");
        assert!(
            read_tail_bounded(&link, 1024).contains("VICTIM-SECRET"),
            "the CLI default must keep following symlinks"
        );
        assert!(!is_regular_file_nofollow(&link));
        assert!(is_regular_file(&link));
    }

    #[test]
    fn read_tail_bounded_returns_whole_small_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("execution.log");
        std::fs::write(&log, "line one\nline two\n").unwrap();
        assert_eq!(read_tail_bounded(&log, 256 * 1024), "line one\nline two\n");
    }

    #[test]
    fn read_tail_bounded_reads_only_the_tail_window() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("execution.log");
        let big = "x".repeat(4096);
        let mut content = String::new();
        for i in 0..100 {
            content.push_str(&format!("{big} line {i}\n"));
        }
        std::fs::write(&log, &content).unwrap();
        let tail = read_tail_bounded(&log, 8192);
        // Bounded well under the file size…
        assert!(tail.len() <= 8192, "tail is {} bytes", tail.len());
        // …starts on a whole line (no torn prefix)…
        assert!(tail.starts_with("xxxx"));
        // …and carries the newest content.
        assert!(tail.contains("line 99"));
        assert!(!tail.contains("line 0\n"));
    }

    #[test]
    fn read_tail_bounded_missing_or_special_file_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_tail_bounded(&dir.path().join("absent.log"), 1024), "");
        // A directory is a non-regular path: refused without opening.
        assert_eq!(read_tail_bounded(dir.path(), 1024), "");
    }
}
