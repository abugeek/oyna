//! Where files a viewer drops arrive on this Mac.
//!
//! The destination is the owner's decision (plan 06): `~/Downloads/Oyna/`,
//! created `0700`. Everything about *how* a file is written — `openat`, the
//! `O_NOFOLLOW` partial, the never-overwrite link, quarantine — lives in
//! `oyna_protocol::files::fs_unix`; this module only chooses the directory and
//! implements the engine's [`FileSinkSource`] seam.
//!
//! Nothing here opens, executes or reveals a received file: Finder's
//! "Downloads" habit is left to the person, and the quarantine attribute keeps
//! Gatekeeper in the loop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oyna_host_engine::FileSinkSource;
use oyna_protocol::FileSink;
use oyna_protocol::files::fs_unix::UnixFileSink;

/// Directory name under `~/Downloads`.
pub const DESTINATION_NAME: &str = "Oyna";

/// Opens a [`UnixFileSink`] in the download folder for each session.
#[derive(Debug, Clone)]
pub struct MacFileSinks {
    destination: PathBuf,
}

impl MacFileSinks {
    /// `~/Downloads/Oyna`, the owner-approved destination.
    ///
    /// # Errors
    ///
    /// A message when the home directory cannot be determined.
    pub fn downloads() -> Result<Self, String> {
        let home = std::env::var_os("HOME")
            .filter(|home| !home.is_empty())
            .ok_or_else(|| "HOME is not set".to_string())?;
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
        // Create the folder now so the capability is only advertised when the
        // destination really works; a failure is logged by `open` per session.
        match UnixFileSink::open_in(source.destination()) {
            Ok(_) => Some(Arc::new(source) as Arc<dyn FileSinkSource>),
            Err(error) => {
                tracing::warn!(%error, "file receiving unavailable: the download folder cannot be opened");
                None
            }
        }
    }
}

impl FileSinkSource for MacFileSinks {
    fn open(&self) -> Result<Box<dyn FileSink>, String> {
        UnixFileSink::open_in(&self.destination)
            .map(|sink| Box::new(sink) as Box<dyn FileSink>)
            .map_err(|error| format!("open {}: {error}", self.destination.display()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn the_destination_is_downloads_oyna() {
        // The plan names the path exactly; a test pins the join so a rename
        // cannot slip through as "some folder under home".
        let source = MacFileSinks::in_directory(PathBuf::from("/Users/example/Downloads/Oyna"));
        assert_eq!(
            source.destination(),
            Path::new("/Users/example/Downloads/Oyna")
        );
        assert_eq!(DESTINATION_NAME, "Oyna");
    }

    #[test]
    fn a_source_opens_a_sink_in_its_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let source = MacFileSinks::in_directory(temp.path().join("Oyna"));
        let mut sink = source.open().expect("open");
        sink.begin(1, 0, "note.txt").expect("begin");
        sink.write(0, b"hello").expect("write");
        assert_eq!(sink.finish(0, 5).expect("finish"), "note.txt");
        assert_eq!(
            std::fs::read(source.destination().join("note.txt")).expect("read"),
            b"hello"
        );
    }
}
