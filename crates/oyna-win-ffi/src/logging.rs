//! Optional file logging for the DLL.
//!
//! The C# app logs its own actions; this routes the Rust side's `tracing`
//! events (viewer connect, handshake fallback, discovery, failures) into the
//! same directory so one `winui.log` and one `ffi.log` describe a run. Called
//! once from `App.OnLaunched` before anything else. Without it the Rust logs go
//! nowhere: the DLL has no console.

use std::ffi::c_char;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tracing_subscriber::fmt::MakeWriter;

use crate::strings::{fail_message, read_string};
use crate::{OYNA_ERROR_INTERNAL, OYNA_ERROR_INVALID_ARGUMENT, OYNA_OK};

/// The longest log directory the app may pass.
const MAX_LOG_DIR_BYTES: usize = 32_768;
/// `ffi.log` inside the app's log directory.
const FILE_NAME: &str = "ffi.log";
/// The file before this one. Together they stay near twice the limit.
const OLD_NAME: &str = "ffi.old.log";
const MAX_LOG_BYTES: u64 = 10 * 1024 * 1024;

static INITIALIZED: AtomicBool = AtomicBool::new(false);

struct Log {
    file: File,
    path: PathBuf,
    size: u64,
}

impl Log {
    fn open(path: PathBuf) -> std::io::Result<Self> {
        let size = std::fs::metadata(&path).map_or(0, |data| data.len());
        // Versions without a limit left files of a gigabyte. Do not keep those.
        if size > 2 * MAX_LOG_BYTES {
            std::fs::remove_file(&path)?;
        } else if size > MAX_LOG_BYTES {
            std::fs::rename(&path, path.with_file_name(OLD_NAME))?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, path, size })
    }
}

#[derive(Clone)]
struct LogFile(Arc<Mutex<Log>>);

impl<'a> MakeWriter<'a> for LogFile {
    type Writer = LogFileGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        LogFileGuard(self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

struct LogFileGuard<'a>(MutexGuard<'a, Log>);

impl Write for LogFileGuard<'_> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if self.0.size > MAX_LOG_BYTES {
            // If the file cannot be replaced now, try again after as much more.
            match Log::open(self.0.path.clone()) {
                Ok(next) => *self.0 = next,
                Err(_) => self.0.size = 0,
            }
        }
        let written = self.0.file.write(buffer)?;
        self.0.size += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.file.flush()
    }
}

/// Install the file logger under `log_dir`, creating it if needed.
///
/// Returns `OYNA_OK` when the logger is installed or was already installed
/// (including when another `tracing` subscriber owns the process). Calling it
/// twice is harmless.
///
/// # Safety
///
/// `log_dir` must be a NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn oyna_win_ffi_init(log_dir: *const c_char) -> i32 {
    if INITIALIZED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return OYNA_OK;
    }
    // SAFETY: `log_dir` is null or a NUL-terminated string per the contract.
    let result = unsafe { install(log_dir) };
    if result != OYNA_OK {
        INITIALIZED.store(false, Ordering::Release);
    }
    result
}

/// # Safety
///
/// `log_dir` must be null or a NUL-terminated UTF-8 string.
unsafe fn install(log_dir: *const c_char) -> i32 {
    // SAFETY: `log_dir` is null or a NUL-terminated string per the contract.
    let directory = match unsafe { read_string(log_dir, MAX_LOG_DIR_BYTES, "log_dir") } {
        Ok(value) if !value.trim().is_empty() => value,
        Ok(_) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, "log_dir must not be empty");
        }
        Err(message) => {
            return fail_message(OYNA_ERROR_INVALID_ARGUMENT, &message);
        }
    };
    let path = Path::new(&directory);
    if let Err(error) = std::fs::create_dir_all(path) {
        return fail_message(
            OYNA_ERROR_INTERNAL,
            &format!("could not create {}: {error}", path.display()),
        );
    }
    let file = match Log::open(path.join(FILE_NAME)) {
        Ok(file) => file,
        Err(error) => {
            return fail_message(
                OYNA_ERROR_INTERNAL,
                &format!("could not open {FILE_NAME}: {error}"),
            );
        }
    };
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(LogFile(Arc::new(Mutex::new(file))));
    match subscriber.try_init() {
        Ok(()) => {
            tracing::info!(
                version = crate::OYNA_WIN_FFI_ABI_VERSION,
                "oyna_win_ffi started"
            );
            OYNA_OK
        }
        // A subscriber already exists (a test harness, or a second call that
        // raced the flag). Logging still works; the file is simply not ours.
        Err(_) => OYNA_OK,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn log_size_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let (path, old) = (dir.path().join(FILE_NAME), dir.path().join(OLD_NAME));
        let fill = |size| File::create(&path).unwrap().set_len(size).unwrap();
        let len = |path: &Path| std::fs::metadata(path).unwrap().len();

        // A huge file from an older version goes away.
        fill(2 * MAX_LOG_BYTES + 1);
        let log = LogFile(Arc::new(Mutex::new(Log::open(path.clone()).unwrap())));
        assert_eq!(len(&path), 0);
        assert!(!old.exists());

        // While running, a full file becomes the old one, again and again.
        let block = vec![b'x'; 1024 * 1024];
        for _ in 0..35 {
            log.make_writer().write_all(&block).unwrap();
            assert!(len(&path) <= MAX_LOG_BYTES + block.len() as u64);
        }
        assert!(len(&old) <= MAX_LOG_BYTES + block.len() as u64);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}
