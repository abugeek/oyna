//! The Unix file sink: `openat`/`O_NOFOLLOW` writes into one directory.
//!
//! This is the only code in Oyna that turns a viewer-supplied name into a file
//! on disk, so it takes the paranoid route the plan asks for:
//!
//! - the destination directory is opened once with `O_DIRECTORY | O_NOFOLLOW`
//!   and every other operation is relative to that fd (`openat`, `linkat`,
//!   `unlinkat`), so no component can be redirected by a symlink swapped in
//!   later;
//! - the partial file is created with
//!   `O_CREAT | O_EXCL | O_WRONLY | O_NOFOLLOW | O_CLOEXEC` and mode `0600`;
//! - the final name is taken with `linkat`, which fails with `EEXIST` instead
//!   of replacing anything, then the partial is unlinked. `linkat` + `unlinkat`
//!   is the plan's `renameat` with the "never overwrite" guarantee made by the
//!   kernel rather than by a check-then-rename race;
//! - a file that is not finished is unlinked by [`FileSink::abort`] or by
//!   `Drop`, so an interrupted transfer leaves no partial behind.
//!
//! Everything goes through `rustix`, so this module needs no `unsafe` (the
//! workspace denies it) and no `libc` types.

#[cfg(target_os = "macos")]
use alloc::format;
use alloc::string::{String, ToString};
use std::path::Path;

#[cfg(target_os = "macos")]
use rustix::fs::XattrFlags;
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags};

use super::names;
use super::names::partial_name;
use super::receiver::{FileSink, SinkError};

/// Quarantine agent name written into `com.apple.quarantine`.
pub const QUARANTINE_AGENT: &str = "Oyna";

/// How many collision names to try before giving up.
const MAX_NAME_ATTEMPTS: u32 = 1_000;

/// A sink that writes into one directory through a directory fd.
pub struct UnixFileSink {
    /// Directory everything is relative to.
    directory: rustix::fd::OwnedFd,
    /// The file currently being written, if any.
    open: Option<Partial>,
}

struct Partial {
    file_index: u16,
    /// Final name as offered (validated, NFC).
    name: String,
    /// Name of the half-written file inside the directory.
    staging: String,
    fd: rustix::fd::OwnedFd,
    written: u64,
}

impl std::fmt::Debug for UnixFileSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The fd has no useful `Debug`; the destination is not printed either,
        // so a log line never carries a full path (plan 06 security checklist).
        formatter
            .debug_struct("UnixFileSink")
            .field(
                "open",
                &self.open.as_ref().map(|partial| partial.name.as_str()),
            )
            .finish_non_exhaustive()
    }
}

impl UnixFileSink {
    /// Creates `directory` (mode `0700`) if needed and opens it for writing.
    ///
    /// # Errors
    ///
    /// The operating system error when the directory cannot be created or
    /// opened, including `ELOOP` when the destination is a symlink.
    pub fn open_in(directory: &Path) -> Result<Self, std::io::Error> {
        Self::open_in_with(directory, true)
    }

    /// [`UnixFileSink::open_in`] but leaves an existing directory's mode alone.
    ///
    /// The host uses this for tests and for a directory whose permissions the
    /// person set deliberately; `/tmp`-style fixtures use it so a tempdir is
    /// not chmod-ed from under the test framework.
    ///
    /// # Errors
    ///
    /// The operating system error when the directory cannot be created or
    /// opened, including `ELOOP` when the destination is a symlink.
    pub fn open_in_with(directory: &Path, create: bool) -> Result<Self, std::io::Error> {
        if create {
            std::fs::create_dir_all(directory)?;
        }
        let fd = rustix::fs::open(
            directory,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(std::io::Error::from)?;
        if create {
            // Apply permissions on the opened descriptor after `O_NOFOLLOW` so
            // a symlink at `directory` can never be chmod-ed before rejection.
            rustix::fs::fchmod(&fd, Mode::from_bits_truncate(0o700))
                .map_err(std::io::Error::from)?;
        }
        Ok(Self {
            directory: fd,
            open: None,
        })
    }

    /// The final name of the file currently being written, if any.
    #[must_use]
    pub fn open_name(&self) -> Option<&str> {
        self.open.as_ref().map(|partial| partial.name.as_str())
    }

    fn unlink_partial(&mut self, partial: &Partial) {
        let _ = rustix::fs::unlinkat(&self.directory, partial.staging.as_str(), AtFlags::empty());
    }

    fn open_partial(
        &mut self,
        transfer_id: u32,
        file_index: u16,
        name: &str,
    ) -> Result<(), SinkError> {
        // Defence in depth: the receiver validates every name first, but a
        // sink that is handed `../x` must never reach `openat`.
        names::validate(name).map_err(|_| SinkError::Io)?;
        let partial = partial_name(name, transfer_id);
        let fd = match Self::create(&self.directory, &partial) {
            Ok(fd) => fd,
            // A crashed transfer can leave its partial behind; the name carries
            // the transfer id, so removing it and retrying is unambiguous.
            Err(rustix::io::Errno::EXIST) => {
                let _ = rustix::fs::unlinkat(&self.directory, partial.as_str(), AtFlags::empty());
                Self::create(&self.directory, &partial).map_err(|_| SinkError::Io)?
            }
            Err(_) => return Err(SinkError::Io),
        };
        self.open = Some(Partial {
            file_index,
            name: name.to_string(),
            staging: partial,
            fd,
            written: 0,
        });
        Ok(())
    }

    fn create(
        directory: &rustix::fd::OwnedFd,
        name: &str,
    ) -> Result<rustix::fd::OwnedFd, rustix::io::Errno> {
        rustix::fs::openat(
            directory,
            name,
            OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_bits_truncate(0o600),
        )
    }

    /// Marks the file quarantined, as a browser download would be.
    ///
    /// macOS only: the attribute is what makes Finder say the file was
    /// downloaded and run Gatekeeper's checks. A failure here is not fatal —
    /// the bytes are already safe on disk.
    fn mark_quarantined(fd: &rustix::fd::OwnedFd) {
        #[cfg(target_os = "macos")]
        {
            use std::time::{SystemTime, UNIX_EPOCH};
            let seconds = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs());
            // flags;hex epoch;agent;uuid — the shape Safari and curl write.
            let value = format!("0081;{seconds:x};{QUARANTINE_AGENT};");
            let _ = rustix::fs::fsetxattr(
                fd,
                "com.apple.quarantine",
                value.as_bytes(),
                XattrFlags::empty(),
            );
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = fd;
        }
    }

    /// Gives the partial its final name without replacing an existing file.
    fn link_final(&mut self, partial: &Partial) -> Result<String, SinkError> {
        use super::names::unique_candidates;
        for candidate in unique_candidates(&partial.name).take(MAX_NAME_ATTEMPTS as usize) {
            let linked = rustix::fs::linkat(
                &self.directory,
                partial.staging.as_str(),
                &self.directory,
                candidate.as_str(),
                AtFlags::empty(),
            );
            let named = match linked {
                Ok(()) | Err(rustix::io::Errno::EXIST) => linked,
                // Android apps may not hard-link, and exFAT cannot. A rename
                // that refuses to replace gives the same guarantee.
                Err(_) => rustix::fs::renameat_with(
                    &self.directory,
                    partial.staging.as_str(),
                    &self.directory,
                    candidate.as_str(),
                    RenameFlags::NOREPLACE,
                ),
            };
            match named {
                Ok(()) => {
                    // Already gone when it was renamed.
                    let _ = rustix::fs::unlinkat(
                        &self.directory,
                        partial.staging.as_str(),
                        AtFlags::empty(),
                    );
                    // Make the rename durable as well as the bytes.
                    let _ = rustix::fs::fsync(&self.directory);
                    return Ok(candidate);
                }
                Err(rustix::io::Errno::EXIST) => {}
                Err(_) => return Err(SinkError::Io),
            }
        }
        Err(SinkError::Io)
    }
}

impl FileSink for UnixFileSink {
    fn begin(&mut self, transfer_id: u32, file_index: u16, name: &str) -> Result<(), SinkError> {
        if let Some(previous) = self.open.take() {
            // The receiver never opens a second file first; if it did, the
            // unfinished one must not survive.
            self.unlink_partial(&previous);
        }
        self.open_partial(transfer_id, file_index, name)
    }

    fn write(&mut self, file_index: u16, mut bytes: &[u8]) -> Result<(), SinkError> {
        let partial = self.open.as_mut().ok_or(SinkError::Io)?;
        if partial.file_index != file_index {
            return Err(SinkError::Io);
        }
        while !bytes.is_empty() {
            match rustix::io::write(&partial.fd, bytes) {
                Ok(0) => return Err(SinkError::NoSpace),
                Ok(written) => {
                    partial.written += written as u64;
                    bytes = bytes.get(written..).unwrap_or_default();
                }
                Err(rustix::io::Errno::INTR) => {}
                Err(rustix::io::Errno::NOSPC | rustix::io::Errno::DQUOT) => {
                    return Err(SinkError::NoSpace);
                }
                Err(_) => return Err(SinkError::Io),
            }
        }
        Ok(())
    }

    fn finish(&mut self, file_index: u16, size: u64) -> Result<String, SinkError> {
        let partial = self.open.take().ok_or(SinkError::Io)?;
        if partial.file_index != file_index || partial.written != size {
            self.open = Some(partial);
            return Err(SinkError::Io);
        }
        if rustix::fs::fsync(&partial.fd).is_err() {
            self.open = Some(partial);
            return Err(SinkError::Io);
        }
        Self::mark_quarantined(&partial.fd);
        match self.link_final(&partial) {
            Ok(saved) => Ok(saved),
            Err(error) => {
                // Keep the partial so `abort` (or `Drop`) can delete it.
                self.open = Some(partial);
                Err(error)
            }
        }
    }

    fn abort(&mut self) {
        if let Some(partial) = self.open.take() {
            self.unlink_partial(&partial);
        }
    }

    fn free_bytes(&self) -> u64 {
        match rustix::fs::fstatvfs(&self.directory) {
            Ok(stat) => stat.f_bavail.saturating_mul(stat.f_frsize),
            // Unknown is treated as "no limit" by the receiver rather than as
            // an empty disk; the write itself reports ENOSPC.
            Err(_) => u64::MAX,
        }
    }
}

impl Drop for UnixFileSink {
    fn drop(&mut self) {
        // A session that ends without a cancel still must not leave a partial.
        if let Some(partial) = self.open.take() {
            let _ =
                rustix::fs::unlinkat(&self.directory, partial.staging.as_str(), AtFlags::empty());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn sink(directory: &Path) -> UnixFileSink {
        UnixFileSink::open_in(directory).expect("open the destination")
    }

    fn read(directory: &Path, name: &str) -> Vec<u8> {
        std::fs::read(directory.join(name)).expect("read the saved file")
    }

    fn entries(directory: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .expect("list")
            .filter_map(std::result::Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_lands_byte_for_byte_with_no_partial_left() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut sink = sink(directory.path());
        sink.begin(1, 0, "notes.txt").expect("begin");
        sink.write(0, b"hello ").expect("write");
        sink.write(0, b"world").expect("write");
        let saved = sink.finish(0, 11).expect("finish");
        assert_eq!(saved, "notes.txt");
        assert_eq!(read(directory.path(), "notes.txt"), b"hello world");
        assert_eq!(entries(directory.path()), ["notes.txt"]);

        // 0600: nobody else on the machine reads what a viewer sent.
        #[cfg(unix)]
        {
            let mode = std::fs::metadata(directory.path().join("notes.txt"))
                .expect("stat")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn the_destination_directory_is_created_private() {
        let parent = tempfile::tempdir().expect("tempdir");
        let destination = parent.path().join("Oyna");
        let _sink = sink(&destination);
        let mode = std::fs::metadata(&destination)
            .expect("stat")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    fn a_duplicate_name_gets_a_unique_path() {
        let directory = tempfile::tempdir().expect("tempdir");
        std::fs::write(directory.path().join("report.pdf"), b"first").expect("seed");

        let mut sink = sink(directory.path());
        sink.begin(2, 0, "report.pdf").expect("begin");
        sink.write(0, b"second").expect("write");
        let saved = sink.finish(0, 6).expect("finish");

        assert_eq!(saved, "report (2).pdf");
        assert_eq!(read(directory.path(), "report.pdf"), b"first");
        assert_eq!(read(directory.path(), "report (2).pdf"), b"second");

        sink.begin(3, 0, "report.pdf").expect("begin");
        sink.write(0, b"third").expect("write");
        assert_eq!(sink.finish(0, 5).expect("finish"), "report (3).pdf");
    }

    #[test]
    fn an_interrupted_transfer_leaves_no_partial_behind() {
        let directory = tempfile::tempdir().expect("tempdir");
        {
            let mut sink = sink(directory.path());
            sink.begin(7, 0, "half.bin").expect("begin");
            sink.write(0, b"half a file").expect("write");
            // Dropped mid-file, as an aborted session would.
        }
        assert_eq!(entries(directory.path()), Vec::<String>::new());

        let mut sink = sink(directory.path());
        sink.begin(8, 0, "half.bin").expect("begin");
        sink.write(0, b"half a file").expect("write");
        sink.abort();
        assert_eq!(entries(directory.path()), Vec::<String>::new());
    }

    #[test]
    fn a_leftover_partial_from_a_crashed_transfer_is_replaced() {
        let directory = tempfile::tempdir().expect("tempdir");
        let stale = directory.path().join(super::partial_name("notes.txt", 4));
        std::fs::write(&stale, b"stale").expect("seed a crashed partial");

        let mut sink = sink(directory.path());
        sink.begin(4, 0, "notes.txt")
            .expect("begin over the leftover");
        sink.write(0, b"fresh").expect("write");
        assert_eq!(sink.finish(0, 5).expect("finish"), "notes.txt");
        assert_eq!(read(directory.path(), "notes.txt"), b"fresh");
        assert_eq!(entries(directory.path()), ["notes.txt"]);
    }

    #[test]
    fn a_symlinked_destination_is_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        let real = root.path().join("real");
        std::fs::create_dir(&real).expect("real dir");
        let link = root.path().join("Oyna");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");

        // The link exists, so `open_in` does not try to create it; O_NOFOLLOW
        // makes the open fail rather than writing through the link.
        assert!(UnixFileSink::open_in_with(&link, false).is_err());
        assert_eq!(entries(&real), Vec::<String>::new());
    }

    #[test]
    fn a_symlink_shadowing_the_target_name_is_never_followed_or_replaced() {
        let root = tempfile::tempdir().expect("tempdir");
        let outside = root.path().join("outside.txt");
        std::fs::write(&outside, b"do not touch").expect("outside file");
        let destination = root.path().join("Oyna");
        std::fs::create_dir(&destination).expect("destination");
        std::os::unix::fs::symlink(&outside, destination.join("notes.txt")).expect("symlink");

        let mut sink = sink(&destination);
        sink.begin(9, 0, "notes.txt").expect("begin");
        sink.write(0, b"payload").expect("write");
        // The target name is taken, so the file is saved beside the symlink.
        let saved = sink.finish(0, 7).expect("finish");
        assert_eq!(saved, "notes (2).txt");
        assert_eq!(std::fs::read(&outside).expect("outside"), b"do not touch");
        assert_eq!(read(&destination, "notes (2).txt"), b"payload");
    }

    #[test]
    fn a_directory_at_the_target_name_is_never_replaced() {
        let root = tempfile::tempdir().expect("tempdir");
        let destination = root.path().join("Oyna");
        std::fs::create_dir_all(destination.join("notes.txt")).expect("a directory in the way");

        let mut sink = sink(&destination);
        sink.begin(10, 0, "notes.txt").expect("begin");
        sink.write(0, b"payload").expect("write");
        assert_eq!(sink.finish(0, 7).expect("finish"), "notes (2).txt");
    }

    #[test]
    fn a_size_mismatch_at_finish_is_an_error_and_leaves_the_partial_for_abort() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut sink = sink(directory.path());
        sink.begin(11, 0, "short.bin").expect("begin");
        sink.write(0, b"abc").expect("write");
        assert_eq!(sink.finish(0, 99), Err(SinkError::Io));
        sink.abort();
        assert_eq!(entries(directory.path()), Vec::<String>::new());
    }

    #[test]
    fn free_space_is_reported_from_the_volume() {
        let directory = tempfile::tempdir().expect("tempdir");
        let sink = sink(directory.path());
        assert!(sink.free_bytes() > 0);
        assert!(
            sink.free_bytes() >= 2 * 1024 * 1024 * 1024,
            "a test volume has room"
        );
    }

    #[test]
    fn the_quarantine_attribute_is_set_on_the_saved_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut sink = sink(directory.path());
        sink.begin(12, 0, "downloaded.txt").expect("begin");
        sink.write(0, b"bytes").expect("write");
        sink.finish(0, 5).expect("finish");

        #[cfg(target_os = "macos")]
        {
            let path = directory.path().join("downloaded.txt");
            let output = std::process::Command::new("xattr")
                .arg("-p")
                .arg("com.apple.quarantine")
                .arg(&path)
                .output()
                .expect("xattr runs");
            assert!(output.status.success(), "no quarantine attribute");
            let value = String::from_utf8_lossy(&output.stdout);
            assert!(value.contains(QUARANTINE_AGENT), "{value}");
        }
    }

    #[test]
    fn a_large_file_is_written_completely() {
        let directory = tempfile::tempdir().expect("tempdir");
        let mut sink = sink(directory.path());
        let chunk: Vec<u8> = (0..16_384u32).map(|n| n as u8).collect();
        let mut expected = Vec::new();
        sink.begin(13, 0, "big.bin").expect("begin");
        for _ in 0..8 {
            sink.write(0, &chunk).expect("write");
            expected.extend_from_slice(&chunk);
        }
        sink.finish(0, expected.len() as u64).expect("finish");
        assert_eq!(read(directory.path(), "big.bin"), expected);
    }

    /// The sink is the last line of defence: even if the receiver were bypassed,
    /// a traversal name never leaves the destination directory.
    #[test]
    fn a_hostile_name_cannot_escape_the_directory() {
        let root = tempfile::tempdir().expect("tempdir");
        let destination = root.path().join("Oyna");
        let mut sink = sink(&destination);
        // The receiver refuses these first; here the sink's own O_EXCL and the
        // `linkat` of a plain basename mean a name with a slash is unusable.
        assert!(sink.begin(14, 0, "../escape.txt").is_err());
        assert_eq!(entries(&destination), Vec::<String>::new());

        // Even a name the sink is given directly, with a separator, is refused
        // before `openat` sees it.
        assert!(sink.begin(15, 0, "a/b").is_err());
        assert!(sink.begin(16, 0, "a\\b").is_err());
        assert!(sink.begin(17, 0, "..").is_err());

        // A name with no separator still lands inside the directory.
        sink.begin(18, 0, "a...b").expect("begin");
        sink.write(0, b"x").expect("write");
        assert_eq!(sink.finish(0, 1).expect("finish"), "a...b");
        assert!(destination.join("a...b").exists());
        assert!(!root.path().join("a...b").exists());
    }
}
