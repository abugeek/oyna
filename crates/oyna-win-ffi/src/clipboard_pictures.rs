//! Pictures between this PC's clipboard and the one a session shows.
//!
//! The shell never handles the bytes: it says "send what is on the clipboard"
//! and hears "a picture arrived". Encoding and decoding take a moment, so both
//! run on a thread of their own; [`oyna_viewer::SharedPictures`] keeps a
//! picture from bouncing.

use std::sync::Arc;

use oyna_viewer::PictureDesk;

use crate::session::SessionInner;

/// Sends this PC's picture to the host, on a thread of its own.
pub(crate) fn send(inner: &Arc<SessionInner>) {
    let session = Arc::clone(inner);
    spawn("oyna-clipboard-send", move || {
        session.pictures.send_from(&Real, |picture| {
            let handle = session.lock_handle();
            let sent = handle.as_ref().is_some_and(|handle| {
                match handle.send_clipboard_picture(picture) {
                    Ok(()) => true,
                    Err(error) => {
                        tracing::warn!(%error, "the clipboard picture was not sent");
                        false
                    }
                }
            });
            tracing::info!(bytes = picture.len(), sent, "clipboard picture to the host");
            sent
        });
    });
}

/// Puts the host's picture on this PC's clipboard, on a thread of its own, and
/// tells the shell.
pub(crate) fn receive(inner: &Arc<SessionInner>, picture: Vec<u8>) {
    let session = Arc::clone(inner);
    spawn("oyna-clipboard-receive", move || {
        if session.pictures.take_into(&Real, &picture) {
            tracing::info!(bytes = picture.len(), "clipboard picture from the host");
            session.clipboard_picture_arrived();
        }
    });
}

fn spawn(name: &str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(work)
    {
        tracing::warn!(%error, "no thread for a clipboard picture");
    }
}

struct Real;

#[cfg(windows)]
impl PictureDesk for Real {
    fn sequence(&self) -> u64 {
        oyna_windows_host::clipboard::sequence_number()
    }
    fn read(&self) -> Option<Vec<u8>> {
        oyna_windows_host::clipboard_picture::read()
    }
    fn write(&self, picture: &[u8]) -> bool {
        oyna_windows_host::clipboard_picture::write(picture)
    }
}

/// The library only runs on Windows; elsewhere it is built for its tests.
#[cfg(not(windows))]
impl PictureDesk for Real {
    fn sequence(&self) -> u64 {
        0
    }
    fn read(&self) -> Option<Vec<u8>> {
        None
    }
    fn write(&self, _picture: &[u8]) -> bool {
        false
    }
}
