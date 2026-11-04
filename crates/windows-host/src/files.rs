//! Where files a viewer drops arrive on this PC.
//!
//! The destination is `%USERPROFILE%\Downloads\Oyna`, matching the Mac host.
//! The writing rules are the Windows half of plan 06:
//!
//! - names are validated again here, and Windows device names (`CON`, `NUL`,
//!   `COM1`, …) are refused rather than handed to `CreateFileW`;
//! - the partial file is created with `CREATE_NEW` and
//!   `FILE_FLAG_OPEN_REPARSE_POINT`, so a link planted under the destination
//!   cannot redirect the write;
//! - the final name is taken with a hard link, which fails instead of
//!   replacing an existing file, then the partial is removed;
//! - a `Zone.Identifier` stream marks the file as downloaded (Mark of the Web),
//!   so Explorer and SmartScreen treat it like a browser download.
//!
//! Nothing here opens, executes or reveals a received file.

#![allow(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use oyna_host_engine::FileSinkSource;
use oyna_protocol::files::names::{partial_name, unique_candidates, validate};
use oyna_protocol::files::{FileSink, SinkError};

/// Directory name under `%USERPROFILE%\Downloads`.
pub const DESTINATION_NAME: &str = "Oyna";

/// `FILE_FLAG_OPEN_REPARSE_POINT`: open the link itself, never its target.
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// `FILE_ATTRIBUTE_REPARSE_POINT`: a directory entry that redirects elsewhere.
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
/// `ERROR_DISK_FULL` and `ERROR_HANDLE_DISK_FULL`.
const ERROR_DISK_FULL: i32 = 112;
const ERROR_HANDLE_DISK_FULL: i32 = 39;

/// How many collision names to try before giving up.
const MAX_NAME_ATTEMPTS: u32 = 1_000;

/// Opens a [`WindowsFileSink`] in the owner's download folder per session.
#[derive(Debug, Clone)]
pub struct WindowsFileSinks {
    destination: PathBuf,
}

impl WindowsFileSinks {
    /// `%USERPROFILE%\Downloads\Oyna`, the owner-approved destination.
    ///
    /// # Errors
    ///
    /// A message when the profile directory cannot be determined.
    pub fn downloads() -> Result<Self, String> {
        let home = std::env::var_os("USERPROFILE")
            .filter(|home| !home.is_empty())
            .ok_or_else(|| "USERPROFILE is not set".to_string())?;
        Ok(Self {
            destination: Path::new(&home).join("Downloads").join(DESTINATION_NAME),
        })
    }

    /// A caller-chosen directory, for tests and rigs.
    #[must_use]
    pub fn in_directory(destination: PathBuf) -> Self {
        Self { destination }
    }

    /// The directory this source writes into.
    #[must_use]
    pub fn destination(&self) -> &Path {
        &self.destination
    }

    /// The source the host advertises, or `None` when the folder cannot be
    /// prepared (the host then simply does not offer files).
    #[must_use]
    pub fn advertised() -> Option<Arc<dyn FileSinkSource>> {
        let source = Self::downloads().ok()?;
        match WindowsFileSink::open_in(&source.destination) {
            Ok(_) => Some(Arc::new(source) as Arc<dyn FileSinkSource>),
            Err(error) => {
                tracing::warn!(
                    %error,
                    "file receiving unavailable: the download folder cannot be opened"
                );
                None
            }
        }
    }
}

impl FileSinkSource for WindowsFileSinks {
    fn open(&self) -> Result<Box<dyn FileSink>, String> {
        WindowsFileSink::open_in(&self.destination)
            .map(|sink| Box::new(sink) as Box<dyn FileSink>)
            .map_err(|error| format!("open {}: {error}", self.destination.display()))
    }
}

/// A sink that writes into one directory with `CREATE_NEW` and no reparse
/// traversal.
pub struct WindowsFileSink {
    destination: PathBuf,
    open: Option<Partial>,
}

struct Partial {
    file_index: u16,
    name: String,
    staging: PathBuf,
    file: File,
    written: u64,
}

impl std::fmt::Debug for WindowsFileSink {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("WindowsFileSink")
            .field(
                "open",
                &self.open.as_ref().map(|partial| partial.name.as_str()),
            )
            .finish_non_exhaustive()
    }
}

impl WindowsFileSink {
    /// Creates `directory` if needed and opens it for writing.
    ///
    /// # Errors
    ///
    /// The operating system error when the directory cannot be created, or a
    /// refusal when the destination itself is a reparse point.
    pub fn open_in(directory: &Path) -> Result<Self, io::Error> {
        std::fs::create_dir_all(directory)?;
        let metadata = std::fs::symlink_metadata(directory)?;
        if metadata.file_type().is_symlink()
            || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the destination is a reparse point",
            ));
        }
        Ok(Self {
            destination: directory.to_path_buf(),
            open: None,
        })
    }

    /// The final name of the file currently being written, if any.
    #[must_use]
    pub fn open_name(&self) -> Option<&str> {
        self.open.as_ref().map(|partial| partial.name.as_str())
    }

    fn remove_staging(path: &Path) {
        let _ = std::fs::remove_file(path);
    }

    fn open_partial(
        &mut self,
        transfer_id: u32,
        file_index: u16,
        name: &str,
    ) -> Result<(), SinkError> {
        let name = windows_name(name)?;
        let staging = self.destination.join(partial_name(&name, transfer_id));
        let file = match Self::create(&staging) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                // A crashed transfer can leave its partial behind; the name
                // carries the transfer id, so removing it is unambiguous.
                Self::remove_staging(&staging);
                Self::create(&staging).map_err(|_| SinkError::Io)?
            }
            Err(_) => return Err(SinkError::Io),
        };
        self.open = Some(Partial {
            file_index,
            name,
            staging,
            file,
            written: 0,
        });
        Ok(())
    }

    fn create(path: &Path) -> Result<File, io::Error> {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    /// Adds the Mark of the Web stream Explorer writes for a download.
    fn mark_quarantined(path: &Path) {
        let mut stream = path.as_os_str().to_os_string();
        stream.push(":Zone.Identifier");
        let stream = PathBuf::from(stream);
        match OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&stream)
        {
            Ok(mut file) => {
                if let Err(error) = file.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n") {
                    tracing::warn!(%error, "could not write the download marker");
                }
            }
            Err(error) => tracing::warn!(%error, "could not open the download marker"),
        }
    }

    /// Gives the staging file its final name without replacing an existing
    /// file.
    fn link_final(destination: &Path, staging: &Path, name: &str) -> Result<String, SinkError> {
        for candidate in unique_candidates(name).take(MAX_NAME_ATTEMPTS as usize) {
            let final_path = destination.join(&candidate);
            match std::fs::hard_link(staging, &final_path) {
                Ok(()) => return Ok(candidate),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(_) => return Err(SinkError::Io),
            }
        }
        Err(SinkError::Io)
    }
}

impl FileSink for WindowsFileSink {
    fn begin(&mut self, transfer_id: u32, file_index: u16, name: &str) -> Result<(), SinkError> {
        if let Some(previous) = self.open.take() {
            Self::remove_staging(&previous.staging);
        }
        self.open_partial(transfer_id, file_index, name)
    }

    fn write(&mut self, file_index: u16, bytes: &[u8]) -> Result<(), SinkError> {
        let partial = self.open.as_mut().ok_or(SinkError::Io)?;
        if partial.file_index != file_index {
            return Err(SinkError::Io);
        }
        match partial.file.write_all(bytes) {
            Ok(()) => {
                partial.written = partial.written.saturating_add(bytes.len() as u64);
                Ok(())
            }
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL)
                ) =>
            {
                Err(SinkError::NoSpace)
            }
            Err(_) => Err(SinkError::Io),
        }
    }

    fn finish(&mut self, file_index: u16, size: u64) -> Result<String, SinkError> {
        let partial = self.open.take().ok_or(SinkError::Io)?;
        if partial.file_index != file_index || partial.written != size {
            Self::remove_staging(&partial.staging);
            return Err(SinkError::Io);
        }
        if partial.file.sync_all().is_err() {
            Self::remove_staging(&partial.staging);
            return Err(SinkError::Io);
        }
        drop(partial.file);
        Self::mark_quarantined(&partial.staging);
        let result = Self::link_final(&self.destination, &partial.staging, &partial.name);
        Self::remove_staging(&partial.staging);
        result
    }

    fn abort(&mut self) {
        if let Some(partial) = self.open.take() {
            Self::remove_staging(&partial.staging);
        }
    }

    fn free_bytes(&self) -> u64 {
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

        let wide: Vec<u16> = self
            .destination
            .as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect();
        let mut available = 0u64;
        // SAFETY: `wide` is a NUL-terminated UTF-16 path and `available` is a
        // live, writable u64 for the call.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &raw mut available,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 { u64::MAX } else { available }
    }
}

impl Drop for WindowsFileSink {
    fn drop(&mut self) {
        if let Some(partial) = self.open.take() {
            Self::remove_staging(&partial.staging);
        }
    }
}

/// Validates an offered name and applies the extra Windows rules.
///
/// Windows resolves device names even under a directory, and strips trailing
/// dots and spaces, so both are refused rather than opened.
fn windows_name(raw: &str) -> Result<String, SinkError> {
    let name = validate(raw).map_err(|_| SinkError::Io)?;
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(SinkError::Io);
    }
    if name
        .chars()
        .any(|character| matches!(character, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(SinkError::Io);
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || upper.strip_prefix("COM").is_some_and(is_device_digit)
        || upper.strip_prefix("LPT").is_some_and(is_device_digit);
    if reserved {
        return Err(SinkError::Io);
    }
    Ok(name)
}

fn is_device_digit(rest: &str) -> bool {
    matches!(rest, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "oyna-files-test-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("tempdir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sink(directory: &Path) -> WindowsFileSink {
        WindowsFileSink::open_in(directory).expect("open the destination")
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
        let temp = TempDir::new();
        let mut sink = sink(temp.path());
        sink.begin(1, 0, "notes.txt").expect("begin");
        sink.write(0, b"hello ").expect("write");
        sink.write(0, b"world").expect("write");
        let saved = sink.finish(0, 11).expect("finish");
        assert_eq!(saved, "notes.txt");
        assert_eq!(
            std::fs::read(temp.path().join("notes.txt")).expect("read"),
            b"hello world"
        );
        assert_eq!(entries(temp.path()), ["notes.txt"]);
    }

    #[test]
    fn a_second_file_with_the_same_name_is_not_overwritten() {
        let temp = TempDir::new();
        let mut sink = sink(temp.path());
        sink.begin(1, 0, "notes.txt").expect("begin");
        sink.write(0, b"one").expect("write");
        sink.finish(0, 3).expect("finish");
        sink.begin(2, 0, "notes.txt").expect("begin");
        sink.write(0, b"two").expect("write");
        let saved = sink.finish(0, 3).expect("finish");
        assert_eq!(saved, "notes (2).txt");
        assert_eq!(
            std::fs::read(temp.path().join("notes.txt")).expect("read"),
            b"one"
        );
        assert_eq!(
            std::fs::read(temp.path().join("notes (2).txt")).expect("read"),
            b"two"
        );
    }

    #[test]
    fn abort_removes_the_partial_and_nothing_else() {
        let temp = TempDir::new();
        let mut sink = sink(temp.path());
        sink.begin(1, 0, "notes.txt").expect("begin");
        sink.write(0, b"half").expect("write");
        sink.abort();
        assert!(
            entries(temp.path()).is_empty(),
            "{:?}",
            entries(temp.path())
        );
    }

    #[test]
    fn the_saved_file_is_marked_as_a_download() {
        let temp = TempDir::new();
        let mut sink = sink(temp.path());
        sink.begin(1, 0, "notes.txt").expect("begin");
        sink.write(0, b"hello").expect("write");
        sink.finish(0, 5).expect("finish");
        let marker = PathBuf::from(format!(
            "{}:Zone.Identifier",
            temp.path().join("notes.txt").display()
        ));
        let text = std::fs::read_to_string(marker).expect("read the marker");
        assert!(text.contains("ZoneId=3"), "{text}");
    }

    #[test]
    fn windows_device_names_are_refused() {
        let temp = TempDir::new();
        let mut sink = sink(temp.path());
        for name in ["CON", "con.txt", "NUL", "COM1", "lpt9.log", "trailing."] {
            assert!(
                sink.begin(1, 0, name).is_err(),
                "{name} should not reach CreateFileW"
            );
        }
        assert!(
            entries(temp.path()).is_empty(),
            "{:?}",
            entries(temp.path())
        );
    }
}
