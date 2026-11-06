//! Windows audio output device mute and volume control for casting sessions (Plan 18 SC4 / Phase 2 D5).
//!
//! When casting starts with audio enabled, the host records the default output device's
//! mute state (WASAPI `IAudioEndpointVolume::GetMute`; if the device has no mute control,
//! its master volume scalar `GetMasterVolumeLevelScalar`) and mutes it.
//! It restores the saved state when audio turns off, the session ends, or (after a crash)
//! at next launch from a saved state file.

#![allow(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use oyna_host_engine::backend::{AudioMuteControl, MuteGuard};
use serde::{Deserialize, Serialize};

/// Persisted audio device state before muting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SavedAudioState {
    /// Device has a master mute control.
    Mute {
        endpoint_id: String,
        previous_mute: bool,
    },
    /// Device has no master mute control, so master volume scalar is muted/restored instead.
    Volume {
        endpoint_id: String,
        previous_volume: f32,
    },
    /// Device has neither mute nor volume controls; muting is safely skipped.
    None,
}

/// Abstract interface to Windows Core Audio endpoint properties for testability.
pub trait WindowsAudioHal: Send + Sync + 'static {
    /// ID or name of the default audio render endpoint (`None` if none active).
    fn default_render_endpoint(&self) -> Result<Option<String>, String>;

    /// Current mute state (`None` if property is absent or unsupported).
    fn get_mute(&self, endpoint_id: &str) -> Result<Option<bool>, String>;

    /// Sets the endpoint's mute property.
    fn set_mute(&self, endpoint_id: &str, mute: bool) -> Result<(), String>;

    /// Current master volume scalar in `0.0..=1.0` (`None` if property is absent or unsupported).
    fn get_volume(&self, endpoint_id: &str) -> Result<Option<f32>, String>;

    /// Sets the endpoint's master volume scalar.
    fn set_volume(&self, endpoint_id: &str, volume: f32) -> Result<(), String>;
}

/// Real Windows implementation using WASAPI `IAudioEndpointVolume`.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone, Copy, Default)]
pub struct WasapiAudioHal;

#[cfg(target_os = "windows")]
impl WindowsAudioHal for WasapiAudioHal {
    fn default_render_endpoint(&self) -> Result<Option<String>, String> {
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };

        // SAFETY: CoInitializeEx is required before calling COM methods on this thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(err) => return Err(format!("CoCreateInstance MMDeviceEnumerator: {err}")),
                };
            match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(device) => {
                    let id_pwstr = match device.GetId() {
                        Ok(id) => id,
                        Err(err) => return Err(format!("IMMDevice::GetId: {err}")),
                    };
                    let id_str = id_pwstr.to_string().unwrap_or_default();
                    Ok(Some(id_str))
                }
                Err(_) => Ok(None),
            }
        }
    }

    fn get_mute(&self, _endpoint_id: &str) -> Result<Option<bool>, String> {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };

        // SAFETY: COM activation of IAudioEndpointVolume.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(err) => return Err(format!("MMDeviceEnumerator: {err}")),
                };
            let device = match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(err) => return Err(format!("GetDefaultAudioEndpoint: {err}")),
            };
            let volume: IAudioEndpointVolume = match device.Activate(CLSCTX_ALL, None) {
                Ok(v) => v,
                Err(err) => return Err(format!("Activate IAudioEndpointVolume: {err}")),
            };
            match volume.GetMute() {
                Ok(muted) => Ok(Some(muted.as_bool())),
                Err(_) => Ok(None),
            }
        }
    }

    fn set_mute(&self, _endpoint_id: &str, mute: bool) -> Result<(), String> {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };

        // SAFETY: COM call to SetMute on IAudioEndpointVolume.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(err) => return Err(format!("MMDeviceEnumerator: {err}")),
                };
            let device = match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(err) => return Err(format!("GetDefaultAudioEndpoint: {err}")),
            };
            let volume: IAudioEndpointVolume = match device.Activate(CLSCTX_ALL, None) {
                Ok(v) => v,
                Err(err) => return Err(format!("Activate IAudioEndpointVolume: {err}")),
            };
            volume
                .SetMute(mute, std::ptr::null())
                .map_err(|err| format!("SetMute: {err}"))
        }
    }

    fn get_volume(&self, _endpoint_id: &str) -> Result<Option<f32>, String> {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };

        // SAFETY: COM call to GetMasterVolumeLevelScalar on IAudioEndpointVolume.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(err) => return Err(format!("MMDeviceEnumerator: {err}")),
                };
            let device = match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(err) => return Err(format!("GetDefaultAudioEndpoint: {err}")),
            };
            let volume: IAudioEndpointVolume = match device.Activate(CLSCTX_ALL, None) {
                Ok(v) => v,
                Err(err) => return Err(format!("Activate IAudioEndpointVolume: {err}")),
            };
            match volume.GetMasterVolumeLevelScalar() {
                Ok(scalar) => Ok(Some(scalar)),
                Err(_) => Ok(None),
            }
        }
    }

    fn set_volume(&self, _endpoint_id: &str, level: f32) -> Result<(), String> {
        use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
        use windows::Win32::Media::Audio::{
            IMMDeviceEnumerator, MMDeviceEnumerator, eMultimedia, eRender,
        };
        use windows::Win32::System::Com::{
            CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        };

        // SAFETY: COM call to SetMasterVolumeLevelScalar on IAudioEndpointVolume.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let enumerator: IMMDeviceEnumerator =
                match CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) {
                    Ok(e) => e,
                    Err(err) => return Err(format!("MMDeviceEnumerator: {err}")),
                };
            let device = match enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) {
                Ok(d) => d,
                Err(err) => return Err(format!("GetDefaultAudioEndpoint: {err}")),
            };
            let volume: IAudioEndpointVolume = match device.Activate(CLSCTX_ALL, None) {
                Ok(v) => v,
                Err(err) => return Err(format!("Activate IAudioEndpointVolume: {err}")),
            };
            volume
                .SetMasterVolumeLevelScalar(level.clamp(0.0, 1.0), std::ptr::null())
                .map_err(|err| format!("SetMasterVolumeLevelScalar: {err}"))
        }
    }
}

/// Fallback / mock implementation when running on non-Windows platforms.
#[cfg(not(target_os = "windows"))]
#[derive(Debug, Clone, Copy, Default)]
pub struct FallbackAudioHal;

#[cfg(not(target_os = "windows"))]
impl WindowsAudioHal for FallbackAudioHal {
    fn default_render_endpoint(&self) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn get_mute(&self, _endpoint_id: &str) -> Result<Option<bool>, String> {
        Ok(None)
    }

    fn set_mute(&self, _endpoint_id: &str, _mute: bool) -> Result<(), String> {
        Ok(())
    }

    fn get_volume(&self, _endpoint_id: &str) -> Result<Option<f32>, String> {
        Ok(None)
    }

    fn set_volume(&self, _endpoint_id: &str, _volume: f32) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub type DefaultHal = WasapiAudioHal;

#[cfg(not(target_os = "windows"))]
pub type DefaultHal = FallbackAudioHal;

/// RAII guard that restores previous output mute/volume when dropped.
#[derive(Debug)]
pub struct WindowsMuteGuard<H: WindowsAudioHal> {
    hal: Arc<H>,
    saved: SavedAudioState,
    state_file_path: PathBuf,
    restored: bool,
}

impl<H: WindowsAudioHal> MuteGuard for WindowsMuteGuard<H> {
    fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        match &self.saved {
            SavedAudioState::Mute {
                endpoint_id,
                previous_mute,
            } => {
                if let Err(error) = self.hal.set_mute(endpoint_id, *previous_mute) {
                    tracing::warn!(%error, endpoint_id, previous_mute, "failed to restore audio mute");
                }
            }
            SavedAudioState::Volume {
                endpoint_id,
                previous_volume,
            } => {
                if let Err(error) = self.hal.set_volume(endpoint_id, *previous_volume) {
                    tracing::warn!(%error, endpoint_id, previous_volume, "failed to restore audio volume");
                }
            }
            SavedAudioState::None => {}
        }
        if self.state_file_path.exists()
            && let Err(error) = std::fs::remove_file(&self.state_file_path)
        {
            tracing::debug!(%error, path = %self.state_file_path.display(), "failed to delete audio state file");
        }
    }
}

impl<H: WindowsAudioHal> Drop for WindowsMuteGuard<H> {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Default path for persisting mute state for crash recovery: `~/.oyna/speaker_mute_restore.json`.
#[must_use]
pub fn default_state_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from);
    state_path_in(&base)
}

/// Default path relative to a given base directory.
#[must_use]
pub fn state_path_in(base: &Path) -> PathBuf {
    base.join(".oyna").join("speaker_mute_restore.json")
}

/// Windows audio output mute controller.
#[derive(Debug, Clone)]
pub struct WindowsAudioOutputMute<H = DefaultHal> {
    hal: Arc<H>,
    state_file_path: PathBuf,
}

impl Default for WindowsAudioOutputMute<DefaultHal> {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsAudioOutputMute<DefaultHal> {
    /// Creates a controller with the default HAL and state file path.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hal_and_path(DefaultHal::default(), default_state_path())
    }

    /// Creates a controller with a custom state file path.
    #[must_use]
    pub fn with_path(path: PathBuf) -> Self {
        Self::with_hal_and_path(DefaultHal::default(), path)
    }
}

impl<H: WindowsAudioHal> WindowsAudioOutputMute<H> {
    /// Creates a controller with a custom HAL implementation and state file path.
    #[must_use]
    pub fn with_hal_and_path(hal: H, path: PathBuf) -> Self {
        Self {
            hal: Arc::new(hal),
            state_file_path: path,
        }
    }

    fn write_state_file(&self, saved: &SavedAudioState) {
        if let Some(parent) = self.state_file_path.parent()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            tracing::warn!(%error, path = %parent.display(), "failed to create state directory");
        }
        match serde_json::to_string_pretty(saved) {
            Ok(json) => {
                if let Err(error) = std::fs::write(&self.state_file_path, json) {
                    tracing::warn!(%error, path = %self.state_file_path.display(), "failed to write audio mute state file");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "failed to serialize audio mute state");
            }
        }
    }
}

impl<H: WindowsAudioHal> AudioMuteControl for WindowsAudioOutputMute<H> {
    fn mute(&self) -> Result<Box<dyn MuteGuard>, String> {
        let Some(endpoint_id) = self.hal.default_render_endpoint()? else {
            tracing::info!("no default audio endpoint found; skipping speaker mute");
            return Ok(Box::new(WindowsMuteGuard {
                hal: Arc::clone(&self.hal),
                saved: SavedAudioState::None,
                state_file_path: self.state_file_path.clone(),
                restored: false,
            }));
        };

        // 1. Try master mute first.
        if let Some(prev_mute) = self.hal.get_mute(&endpoint_id)? {
            let saved = SavedAudioState::Mute {
                endpoint_id: endpoint_id.clone(),
                previous_mute: prev_mute,
            };
            self.write_state_file(&saved);
            self.hal.set_mute(&endpoint_id, true)?;
            tracing::info!(%endpoint_id, prev_mute, "muted Windows audio endpoint");
            return Ok(Box::new(WindowsMuteGuard {
                hal: Arc::clone(&self.hal),
                saved,
                state_file_path: self.state_file_path.clone(),
                restored: false,
            }));
        }

        // 2. Fallback to master volume scalar.
        if let Some(prev_volume) = self.hal.get_volume(&endpoint_id)? {
            let saved = SavedAudioState::Volume {
                endpoint_id: endpoint_id.clone(),
                previous_volume: prev_volume,
            };
            self.write_state_file(&saved);
            self.hal.set_volume(&endpoint_id, 0.0)?;
            tracing::info!(
                %endpoint_id,
                prev_volume,
                "endpoint has no master mute; muted volume scalar to 0.0"
            );
            return Ok(Box::new(WindowsMuteGuard {
                hal: Arc::clone(&self.hal),
                saved,
                state_file_path: self.state_file_path.clone(),
                restored: false,
            }));
        }

        // 3. Neither mute nor volume control supported.
        let saved = SavedAudioState::None;
        tracing::debug!(%endpoint_id, "endpoint has no mute or volume control; skipped");
        Ok(Box::new(WindowsMuteGuard {
            hal: Arc::clone(&self.hal),
            saved,
            state_file_path: self.state_file_path.clone(),
            restored: false,
        }))
    }

    fn restore_leftover(&self) -> Result<(), String> {
        if !self.state_file_path.exists() {
            return Ok(());
        }
        let content = std::fs::read_to_string(&self.state_file_path)
            .map_err(|error| format!("failed to read crash state file: {error}"))?;
        let saved: SavedAudioState = serde_json::from_str(&content)
            .map_err(|error| format!("failed to parse crash state file: {error}"))?;
        tracing::info!(
            ?saved,
            "restoring audio output state from crash recovery file"
        );

        let default_endpoint = self.hal.default_render_endpoint().ok().flatten();
        match saved {
            SavedAudioState::Mute {
                endpoint_id,
                previous_mute,
            } => {
                let target = if self.hal.get_mute(&endpoint_id).is_ok() {
                    endpoint_id
                } else {
                    default_endpoint.unwrap_or(endpoint_id)
                };
                if let Err(error) = self.hal.set_mute(&target, previous_mute) {
                    tracing::warn!(%error, %target, previous_mute, "failed to restore leftover mute");
                }
            }
            SavedAudioState::Volume {
                endpoint_id,
                previous_volume,
            } => {
                let target = if self.hal.get_volume(&endpoint_id).is_ok() {
                    endpoint_id
                } else {
                    default_endpoint.unwrap_or(endpoint_id)
                };
                if let Err(error) = self.hal.set_volume(&target, previous_volume) {
                    tracing::warn!(%error, %target, previous_volume, "failed to restore leftover volume");
                }
            }
            SavedAudioState::None => {}
        }

        if let Err(error) = std::fs::remove_file(&self.state_file_path) {
            tracing::debug!(%error, "failed to delete crash state file after recovery");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct MockState {
        default_endpoint: Option<String>,
        mute: Option<bool>,
        volume: Option<f32>,
    }

    #[derive(Debug, Clone, Default)]
    struct MockHal(Arc<Mutex<MockState>>);

    impl WindowsAudioHal for MockHal {
        fn default_render_endpoint(&self) -> Result<Option<String>, String> {
            Ok(self.0.lock().expect("lock").default_endpoint.clone())
        }

        fn get_mute(&self, _endpoint_id: &str) -> Result<Option<bool>, String> {
            Ok(self.0.lock().expect("lock").mute)
        }

        fn set_mute(&self, _endpoint_id: &str, mute: bool) -> Result<(), String> {
            self.0.lock().expect("lock").mute = Some(mute);
            Ok(())
        }

        fn get_volume(&self, _endpoint_id: &str) -> Result<Option<f32>, String> {
            Ok(self.0.lock().expect("lock").volume)
        }

        fn set_volume(&self, _endpoint_id: &str, volume: f32) -> Result<(), String> {
            self.0.lock().expect("lock").volume = Some(volume);
            Ok(())
        }
    }

    #[test]
    fn test_windows_mute_and_restore_with_master_mute() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_endpoint: Some("{0.0.0.00000000}.{default-speakers}".to_string()),
            mute: Some(false),
            volume: Some(0.85),
        })));

        let controller = WindowsAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let mut guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").mute, Some(true));
            assert!(state_path.exists());

            guard.restore();
            assert_eq!(hal.0.lock().expect("lock").mute, Some(false));
            assert!(!state_path.exists());
        }

        assert_eq!(hal.0.lock().expect("lock").mute, Some(false));
    }

    #[test]
    fn test_windows_mute_guard_restores_on_drop() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_endpoint: Some("{0.0.0.00000000}.{default-speakers}".to_string()),
            mute: Some(false),
            volume: Some(0.85),
        })));

        let controller = WindowsAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let _guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").mute, Some(true));
            assert!(state_path.exists());
        }

        assert_eq!(hal.0.lock().expect("lock").mute, Some(false));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_windows_mute_fallback_to_volume_scalar() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_endpoint: Some("{0.0.0.00000000}.{bluetooth-audio}".to_string()),
            mute: None,
            volume: Some(0.65),
        })));

        let controller = WindowsAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").volume, Some(0.0));
            assert!(state_path.exists());
            drop(guard);
        }

        assert_eq!(hal.0.lock().expect("lock").volume, Some(0.65));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_windows_crash_recovery_from_state_file() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let saved = SavedAudioState::Mute {
            endpoint_id: "{0.0.0.00000000}.{speakers}".to_string(),
            previous_mute: false,
        };
        let json = serde_json::to_string_pretty(&saved).expect("json");
        std::fs::write(&state_path, json).expect("write crash file");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_endpoint: Some("{0.0.0.00000000}.{speakers}".to_string()),
            mute: Some(true),
            volume: Some(1.0),
        })));

        let controller = WindowsAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());
        controller.restore_leftover().expect("restore succeeds");

        assert_eq!(hal.0.lock().expect("lock").mute, Some(false));
        assert!(!state_path.exists());
    }
}
