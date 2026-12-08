//! macOS audio output device mute and volume control for casting sessions (Plan 18 SC4 / Phase 2 D5).
//!
//! When casting starts with audio enabled, the host records the default output device's
//! mute state (CoreAudio `kAudioDevicePropertyMute`; if the device has no mute control,
//! its volume scalar `kAudioDevicePropertyVolumeScalar`) and mutes it.
//! It restores the saved state when audio turns off, the session ends, or (after a crash)
//! at next launch from a saved state file.

#![allow(unsafe_code)]
#![allow(clippy::cast_possible_truncation)]

use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::sync::Arc;

use objc2_core_audio::{
    AudioObjectGetPropertyData, AudioObjectHasProperty, AudioObjectIsPropertySettable,
    AudioObjectPropertyAddress, AudioObjectSetPropertyData, kAudioDevicePropertyMute,
    kAudioDevicePropertyVolumeScalar, kAudioHardwareNoError,
    kAudioHardwarePropertyDefaultOutputDevice, kAudioObjectPropertyElementMain,
    kAudioObjectPropertyScopeGlobal, kAudioObjectPropertyScopeOutput, kAudioObjectSystemObject,
    kAudioObjectUnknown,
};
use oyna_host_engine::backend::{AudioMuteControl, MuteGuard};
use serde::{Deserialize, Serialize};

/// Maximum per-channel CoreAudio element index probed when `kAudioObjectPropertyElementMain`
/// is unavailable or read-only.
const MAX_CHANNEL_ELEMENT: u32 = 8;

/// Persisted audio device state before muting.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum SavedAudioState {
    /// Device has a hardware mute control on the main element.
    Mute { device_id: u32, previous_mute: bool },
    /// Device exposes hardware mute controls on individual channel elements.
    ChannelMutes {
        device_id: u32,
        channels: Vec<(u32, bool)>,
    },
    /// Device has no mute control, so volume scalar on the main element is muted/restored instead
    /// (e.g. Bluetooth headphones).
    Volume {
        device_id: u32,
        previous_volume: f32,
    },
    /// Device exposes volume controls only on individual channel elements.
    ChannelVolumes {
        device_id: u32,
        channels: Vec<(u32, f32)>,
    },
    /// Device has neither mute nor volume controls; muting is safely skipped.
    None,
}

/// Abstract interface to CoreAudio HAL device properties for testability.
pub trait AudioDeviceHal: Send + Sync + 'static {
    /// ID of the default audio output device.
    fn default_output_device(&self) -> Option<u32>;

    /// Current mute state on `element` (`None` if property is absent or read-only).
    ///
    /// # Errors
    ///
    /// Returns error message on CoreAudio HAL query failure.
    fn get_mute(&self, device_id: u32, element: u32) -> Result<Option<bool>, String>;

    /// Sets the device's mute property on `element`.
    ///
    /// # Errors
    ///
    /// Returns error message on CoreAudio HAL set failure.
    fn set_mute(&self, device_id: u32, element: u32, mute: bool) -> Result<(), String>;

    /// Current volume scalar on `element` in `0.0..=1.0` (`None` if property is absent or read-only).
    ///
    /// # Errors
    ///
    /// Returns error message on CoreAudio HAL query failure.
    fn get_volume(&self, device_id: u32, element: u32) -> Result<Option<f32>, String>;

    /// Sets the device's volume scalar on `element`.
    ///
    /// # Errors
    ///
    /// Returns error message on CoreAudio HAL set failure.
    fn set_volume(&self, device_id: u32, element: u32, volume: f32) -> Result<(), String>;
}

/// Real implementation of [`AudioDeviceHal`] backed by macOS CoreAudio HAL.
#[derive(Debug, Clone, Copy, Default)]
pub struct CoreAudioHal;

impl AudioDeviceHal for CoreAudioHal {
    fn default_output_device(&self) -> Option<u32> {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioHardwarePropertyDefaultOutputDevice,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let mut device_id = kAudioObjectUnknown;
        let mut size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
        // SAFETY: `address` points to a valid AudioObjectPropertyAddress on the stack.
        // `size` and `device_id` are valid out-pointers of appropriate size and alignment.
        let status = unsafe {
            AudioObjectGetPropertyData(
                u32::try_from(kAudioObjectSystemObject).unwrap_or(1),
                NonNull::from(&address),
                0,
                std::ptr::null::<c_void>(),
                NonNull::from(&mut size),
                NonNull::from(&mut device_id).cast(),
            )
        };
        if status != kAudioHardwareNoError || device_id == kAudioObjectUnknown {
            None
        } else {
            Some(device_id)
        }
    }

    fn get_mute(&self, device_id: u32, element: u32) -> Result<Option<bool>, String> {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyMute,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: element,
        };
        // SAFETY: `address` points to an initialised property address struct.
        let has_prop = unsafe { AudioObjectHasProperty(device_id, NonNull::from(&address)) };
        if !has_prop {
            return Ok(None);
        }

        let mut settable: u8 = 0;
        // SAFETY: `address` and `settable` are valid stack references.
        let status = unsafe {
            AudioObjectIsPropertySettable(
                device_id,
                NonNull::from(&address),
                NonNull::from(&mut settable),
            )
        };
        if status != kAudioHardwareNoError || settable == 0 {
            return Ok(None);
        }

        let mut mute: u32 = 0;
        let mut size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
        // SAFETY: `address`, `size` and `mute` are valid out-pointers of documented size.
        let status = unsafe {
            AudioObjectGetPropertyData(
                device_id,
                NonNull::from(&address),
                0,
                std::ptr::null::<c_void>(),
                NonNull::from(&mut size),
                NonNull::from(&mut mute).cast(),
            )
        };
        if status != kAudioHardwareNoError {
            return Err(format!("CoreAudio get mute failed with status {status}"));
        }
        Ok(Some(mute != 0))
    }

    fn set_mute(&self, device_id: u32, element: u32, mute: bool) -> Result<(), String> {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyMute,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: element,
        };
        let mut value = u32::from(mute);
        let size = u32::try_from(std::mem::size_of::<u32>()).unwrap_or(4);
        // SAFETY: `address` and `value` are valid references matching `size`.
        let status = unsafe {
            AudioObjectSetPropertyData(
                device_id,
                NonNull::from(&address),
                0,
                std::ptr::null::<c_void>(),
                size,
                NonNull::from(&mut value).cast(),
            )
        };
        if status != kAudioHardwareNoError {
            return Err(format!("CoreAudio set mute failed with status {status}"));
        }
        Ok(())
    }

    fn get_volume(&self, device_id: u32, element: u32) -> Result<Option<f32>, String> {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyVolumeScalar,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: element,
        };
        // SAFETY: `address` points to an initialised property address struct.
        let has_prop = unsafe { AudioObjectHasProperty(device_id, NonNull::from(&address)) };
        if !has_prop {
            return Ok(None);
        }

        let mut settable: u8 = 0;
        // SAFETY: `address` and `settable` are valid stack references.
        let status = unsafe {
            AudioObjectIsPropertySettable(
                device_id,
                NonNull::from(&address),
                NonNull::from(&mut settable),
            )
        };
        if status != kAudioHardwareNoError || settable == 0 {
            return Ok(None);
        }

        let mut volume: f32 = 0.0;
        let mut size = u32::try_from(std::mem::size_of::<f32>()).unwrap_or(4);
        // SAFETY: `address`, `size` and `volume` are valid out-pointers of documented size.
        let status = unsafe {
            AudioObjectGetPropertyData(
                device_id,
                NonNull::from(&address),
                0,
                std::ptr::null::<c_void>(),
                NonNull::from(&mut size),
                NonNull::from(&mut volume).cast(),
            )
        };
        if status != kAudioHardwareNoError {
            return Err(format!("CoreAudio get volume failed with status {status}"));
        }
        Ok(Some(volume))
    }

    fn set_volume(&self, device_id: u32, element: u32, volume: f32) -> Result<(), String> {
        let address = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyVolumeScalar,
            mScope: kAudioObjectPropertyScopeOutput,
            mElement: element,
        };
        let mut value = volume.clamp(0.0, 1.0);
        let size = u32::try_from(std::mem::size_of::<f32>()).unwrap_or(4);
        // SAFETY: `address` and `value` are valid references matching `size`.
        let status = unsafe {
            AudioObjectSetPropertyData(
                device_id,
                NonNull::from(&address),
                0,
                std::ptr::null::<c_void>(),
                size,
                NonNull::from(&mut value).cast(),
            )
        };
        if status != kAudioHardwareNoError {
            return Err(format!("CoreAudio set volume failed with status {status}"));
        }
        Ok(())
    }
}

/// RAII guard that restores previous output mute/volume when dropped.
#[derive(Debug)]
pub struct MacMuteGuard<H: AudioDeviceHal> {
    hal: Arc<H>,
    saved: SavedAudioState,
    state_file_path: PathBuf,
    restored: bool,
}

impl<H: AudioDeviceHal> MuteGuard for MacMuteGuard<H> {
    fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        match &self.saved {
            SavedAudioState::Mute {
                device_id,
                previous_mute,
            } => {
                if let Err(error) =
                    self.hal
                        .set_mute(*device_id, kAudioObjectPropertyElementMain, *previous_mute)
                {
                    tracing::warn!(%error, device_id, previous_mute, "failed to restore audio mute");
                }
            }
            SavedAudioState::ChannelMutes {
                device_id,
                channels,
            } => {
                for &(element, previous_mute) in channels {
                    if let Err(error) = self.hal.set_mute(*device_id, element, previous_mute) {
                        tracing::warn!(%error, device_id, element, previous_mute, "failed to restore channel mute");
                    }
                }
            }
            SavedAudioState::Volume {
                device_id,
                previous_volume,
            } => {
                if let Err(error) = self.hal.set_volume(
                    *device_id,
                    kAudioObjectPropertyElementMain,
                    *previous_volume,
                ) {
                    tracing::warn!(%error, device_id, previous_volume, "failed to restore audio volume");
                }
            }
            SavedAudioState::ChannelVolumes {
                device_id,
                channels,
            } => {
                for &(element, previous_volume) in channels {
                    if let Err(error) = self.hal.set_volume(*device_id, element, previous_volume) {
                        tracing::warn!(%error, device_id, element, previous_volume, "failed to restore channel volume");
                    }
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

impl<H: AudioDeviceHal> Drop for MacMuteGuard<H> {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Default path for persisting mute state for crash recovery: `~/.oyna/speaker_mute_restore.json`.
#[must_use]
pub fn default_state_path() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("/tmp"), PathBuf::from);
    state_path_in(&home)
}

/// Default path relative to a given home directory.
#[must_use]
pub fn state_path_in(home: &Path) -> PathBuf {
    home.join(".oyna").join("speaker_mute_restore.json")
}

/// macOS audio output mute controller.
#[derive(Debug, Clone)]
pub struct MacAudioOutputMute<H = CoreAudioHal> {
    hal: Arc<H>,
    state_file_path: PathBuf,
}

impl Default for MacAudioOutputMute<CoreAudioHal> {
    fn default() -> Self {
        Self::new()
    }
}

impl MacAudioOutputMute<CoreAudioHal> {
    /// Creates a controller with the real CoreAudio HAL and the default state file path.
    #[must_use]
    pub fn new() -> Self {
        Self::with_hal_and_path(CoreAudioHal, default_state_path())
    }

    /// Creates a controller with a custom state file path.
    #[must_use]
    pub fn with_path(path: PathBuf) -> Self {
        Self::with_hal_and_path(CoreAudioHal, path)
    }
}

impl<H: AudioDeviceHal> MacAudioOutputMute<H> {
    /// Creates a controller with a custom HAL implementation and state file path.
    #[must_use]
    pub fn with_hal_and_path(hal: H, path: PathBuf) -> Self {
        Self {
            hal: Arc::new(hal),
            state_file_path: path,
        }
    }

    fn guard(&self, saved: SavedAudioState) -> Box<dyn MuteGuard> {
        Box::new(MacMuteGuard {
            hal: Arc::clone(&self.hal),
            saved,
            state_file_path: self.state_file_path.clone(),
            restored: false,
        })
    }

    fn collect_channel_mutes(&self, device_id: u32) -> Result<Vec<(u32, bool)>, String> {
        let mut channels = Vec::new();
        for element in 1..=MAX_CHANNEL_ELEMENT {
            if let Some(prev) = self.hal.get_mute(device_id, element)? {
                channels.push((element, prev));
            }
        }
        Ok(channels)
    }

    fn collect_channel_volumes(&self, device_id: u32) -> Result<Vec<(u32, f32)>, String> {
        let mut channels = Vec::new();
        for element in 1..=MAX_CHANNEL_ELEMENT {
            if let Some(prev) = self.hal.get_volume(device_id, element)? {
                channels.push((element, prev));
            }
        }
        Ok(channels)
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

impl<H: AudioDeviceHal> AudioMuteControl for MacAudioOutputMute<H> {
    fn mute(&self) -> Result<Box<dyn MuteGuard>, String> {
        let Some(device_id) = self.hal.default_output_device() else {
            tracing::info!("no default output device found; skipping speaker mute");
            return Ok(self.guard(SavedAudioState::None));
        };
        let main = kAudioObjectPropertyElementMain;

        // 1. Try hardware mute property on the main element first.
        if let Some(prev_mute) = self.hal.get_mute(device_id, main)? {
            let saved = SavedAudioState::Mute {
                device_id,
                previous_mute: prev_mute,
            };
            self.write_state_file(&saved);
            self.hal.set_mute(device_id, main, true)?;
            tracing::info!(device_id, prev_mute, "muted macOS audio output device");
            return Ok(self.guard(saved));
        }

        // 2. Try per-channel hardware mute properties (elements 1..=8).
        let channel_mutes = self.collect_channel_mutes(device_id)?;
        if !channel_mutes.is_empty() {
            let saved = SavedAudioState::ChannelMutes {
                device_id,
                channels: channel_mutes.clone(),
            };
            self.write_state_file(&saved);
            for &(element, _) in &channel_mutes {
                self.hal.set_mute(device_id, element, true)?;
            }
            tracing::info!(
                device_id,
                channels = channel_mutes.len(),
                "muted macOS audio output device channels"
            );
            return Ok(self.guard(saved));
        }

        // 3. Fallback to volume scalar on the main element (e.g. Bluetooth headphones).
        if let Some(prev_volume) = self.hal.get_volume(device_id, main)? {
            let saved = SavedAudioState::Volume {
                device_id,
                previous_volume: prev_volume,
            };
            self.write_state_file(&saved);
            self.hal.set_volume(device_id, main, 0.0)?;
            tracing::info!(
                device_id,
                prev_volume,
                "device has no hardware mute; muted volume scalar to 0.0"
            );
            return Ok(self.guard(saved));
        }

        // 4. Fallback to per-channel volume scalars (e.g. built-in speakers / analog jacks).
        let channel_volumes = self.collect_channel_volumes(device_id)?;
        if !channel_volumes.is_empty() {
            let saved = SavedAudioState::ChannelVolumes {
                device_id,
                channels: channel_volumes.clone(),
            };
            self.write_state_file(&saved);
            for &(element, _) in &channel_volumes {
                self.hal.set_volume(device_id, element, 0.0)?;
            }
            tracing::info!(
                device_id,
                channels = channel_volumes.len(),
                "muted macOS audio output channel volumes to 0.0"
            );
            return Ok(self.guard(saved));
        }

        // 5. Device does not support either mute or volume control (e.g. HDMI/DisplayPort).
        tracing::warn!(
            device_id,
            "default output device has no settable mute or volume control; speakers not muted"
        );
        Ok(self.guard(SavedAudioState::None))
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

        let default_device = self.hal.default_output_device();
        let main = kAudioObjectPropertyElementMain;
        match saved {
            SavedAudioState::Mute {
                device_id,
                previous_mute,
            } => {
                let target = if self.hal.get_mute(device_id, main).is_ok() {
                    device_id
                } else {
                    default_device.unwrap_or(device_id)
                };
                if let Err(error) = self.hal.set_mute(target, main, previous_mute) {
                    tracing::warn!(%error, target, previous_mute, "failed to restore leftover mute");
                }
            }
            SavedAudioState::ChannelMutes {
                device_id,
                channels,
            } => {
                let target = if channels
                    .first()
                    .is_some_and(|&(el, _)| self.hal.get_mute(device_id, el).is_ok())
                {
                    device_id
                } else {
                    default_device.unwrap_or(device_id)
                };
                for (element, previous_mute) in channels {
                    if let Err(error) = self.hal.set_mute(target, element, previous_mute) {
                        tracing::warn!(%error, target, element, previous_mute, "failed to restore leftover channel mute");
                    }
                }
            }
            SavedAudioState::Volume {
                device_id,
                previous_volume,
            } => {
                let target = if self.hal.get_volume(device_id, main).is_ok() {
                    device_id
                } else {
                    default_device.unwrap_or(device_id)
                };
                if let Err(error) = self.hal.set_volume(target, main, previous_volume) {
                    tracing::warn!(%error, target, previous_volume, "failed to restore leftover volume");
                }
            }
            SavedAudioState::ChannelVolumes {
                device_id,
                channels,
            } => {
                let target = if channels
                    .first()
                    .is_some_and(|&(el, _)| self.hal.get_volume(device_id, el).is_ok())
                {
                    device_id
                } else {
                    default_device.unwrap_or(device_id)
                };
                for (element, previous_volume) in channels {
                    if let Err(error) = self.hal.set_volume(target, element, previous_volume) {
                        tracing::warn!(%error, target, element, previous_volume, "failed to restore leftover channel volume");
                    }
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
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Debug, Default)]
    struct MockState {
        default_dev: Option<u32>,
        mute: HashMap<u32, bool>,
        volume: HashMap<u32, f32>,
    }

    #[derive(Debug, Clone, Default)]
    struct MockHal(Arc<Mutex<MockState>>);

    impl AudioDeviceHal for MockHal {
        fn default_output_device(&self) -> Option<u32> {
            self.0.lock().expect("lock").default_dev
        }

        fn get_mute(&self, _device_id: u32, element: u32) -> Result<Option<bool>, String> {
            Ok(self.0.lock().expect("lock").mute.get(&element).copied())
        }

        fn set_mute(&self, _device_id: u32, element: u32, mute: bool) -> Result<(), String> {
            self.0.lock().expect("lock").mute.insert(element, mute);
            Ok(())
        }

        fn get_volume(&self, _device_id: u32, element: u32) -> Result<Option<f32>, String> {
            Ok(self.0.lock().expect("lock").volume.get(&element).copied())
        }

        fn set_volume(&self, _device_id: u32, element: u32, volume: f32) -> Result<(), String> {
            self.0.lock().expect("lock").volume.insert(element, volume);
            Ok(())
        }
    }

    #[test]
    fn test_mute_and_restore_with_hardware_mute() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(42),
            mute: HashMap::from([(0, false)]),
            volume: HashMap::from([(0, 0.8)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let mut guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").mute.get(&0), Some(&true));
            assert!(state_path.exists(), "state file written while muted");

            // Explicit restore
            guard.restore();
            assert_eq!(hal.0.lock().expect("lock").mute.get(&0), Some(&false));
            assert!(!state_path.exists(), "state file cleaned up after restore");
        }

        // Dropping guard when already restored should not double-unmute
        assert_eq!(hal.0.lock().expect("lock").mute.get(&0), Some(&false));
    }

    #[test]
    fn test_mute_guard_restores_on_drop() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(42),
            mute: HashMap::from([(0, false)]),
            volume: HashMap::from([(0, 0.8)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let _guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").mute.get(&0), Some(&true));
            assert!(state_path.exists());
        } // guard dropped here

        assert_eq!(hal.0.lock().expect("lock").mute.get(&0), Some(&false));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_mute_fallback_to_per_channel_mutes() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(77),
            mute: HashMap::from([(1, false), (2, false)]),
            volume: HashMap::new(),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let guard = controller.mute().expect("mute succeeds");
            let state = hal.0.lock().expect("lock");
            assert_eq!(state.mute.get(&1), Some(&true));
            assert_eq!(state.mute.get(&2), Some(&true));
            drop(state);
            assert!(state_path.exists());
            drop(guard);
        }

        let state = hal.0.lock().expect("lock");
        assert_eq!(state.mute.get(&1), Some(&false));
        assert_eq!(state.mute.get(&2), Some(&false));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_mute_fallback_to_volume_scalar_bluetooth_headphones() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        // Device has no hardware mute, but has volume scalar 0.72
        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(99),
            mute: HashMap::new(),
            volume: HashMap::from([(0, 0.72)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let guard = controller.mute().expect("mute succeeds");
            assert_eq!(hal.0.lock().expect("lock").volume.get(&0), Some(&0.0));
            assert!(state_path.exists());
            drop(guard);
        }

        assert_eq!(hal.0.lock().expect("lock").volume.get(&0), Some(&0.72));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_mute_fallback_to_per_channel_volumes() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(88),
            mute: HashMap::new(),
            volume: HashMap::from([(1, 0.65), (2, 0.65)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());

        {
            let guard = controller.mute().expect("mute succeeds");
            let state = hal.0.lock().expect("lock");
            assert_eq!(state.volume.get(&1), Some(&0.0));
            assert_eq!(state.volume.get(&2), Some(&0.0));
            drop(state);
            assert!(state_path.exists());
            drop(guard);
        }

        let state = hal.0.lock().expect("lock");
        assert_eq!(state.volume.get(&1), Some(&0.65));
        assert_eq!(state.volume.get(&2), Some(&0.65));
        assert!(!state_path.exists());
    }

    #[test]
    fn test_mute_device_without_mute_or_volume() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(101),
            mute: HashMap::new(),
            volume: HashMap::new(),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal, state_path.clone());
        let guard = controller.mute().expect("succeeds with no-op");
        drop(guard);
        assert!(!state_path.exists());
    }

    #[test]
    fn test_crash_recovery_from_state_file() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        // Simulate host crash: state file left behind, device currently muted
        let saved = SavedAudioState::Mute {
            device_id: 55,
            previous_mute: false,
        };
        let json = serde_json::to_string_pretty(&saved).expect("json");
        std::fs::write(&state_path, json).expect("write crash file");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(55),
            mute: HashMap::from([(0, true)]),
            volume: HashMap::from([(0, 1.0)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());
        controller.restore_leftover().expect("restore succeeds");

        assert_eq!(
            hal.0.lock().expect("lock").mute.get(&0),
            Some(&false),
            "restored unmuted state"
        );
        assert!(!state_path.exists(), "crash file deleted after recovery");
    }

    #[test]
    fn test_crash_recovery_per_channel_volumes() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let state_path = temp_dir.path().join("mute_state.json");

        let saved = SavedAudioState::ChannelVolumes {
            device_id: 66,
            channels: vec![(1, 0.5), (2, 0.75)],
        };
        let json = serde_json::to_string_pretty(&saved).expect("json");
        std::fs::write(&state_path, json).expect("write crash file");

        let hal = MockHal(Arc::new(Mutex::new(MockState {
            default_dev: Some(66),
            mute: HashMap::new(),
            volume: HashMap::from([(1, 0.0), (2, 0.0)]),
        })));

        let controller = MacAudioOutputMute::with_hal_and_path(hal.clone(), state_path.clone());
        controller.restore_leftover().expect("restore succeeds");

        let state = hal.0.lock().expect("lock");
        assert_eq!(state.volume.get(&1), Some(&0.5));
        assert_eq!(state.volume.get(&2), Some(&0.75));
        assert!(!state_path.exists(), "crash file deleted after recovery");
    }
}
