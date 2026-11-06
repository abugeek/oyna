//! Power and battery status detection for pre-connect and background efficiency.
//!
//! Desktops and mains-powered machines allow speculative operations (like
//! pre-connecting on card hover to warm the host encoder); battery-powered
//! devices (laptops on battery, phones, tablets) disable pre-connect to preserve
//! battery life.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

/// Optional override for unit testing battery / mains detection.
static TEST_BATTERY_OVERRIDE: AtomicBool = AtomicBool::new(false);
static TEST_OVERRIDE_ACTIVE: AtomicBool = AtomicBool::new(false);
static TEST_BATTERY_LOCK: Mutex<()> = Mutex::new(());

/// A RAII guard ensuring tests that override battery status execute without racing.
#[must_use]
pub struct BatteryOverrideGuard {
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl std::fmt::Debug for BatteryOverrideGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatteryOverrideGuard")
            .finish_non_exhaustive()
    }
}

impl Drop for BatteryOverrideGuard {
    fn drop(&mut self) {
        TEST_OVERRIDE_ACTIVE.store(false, Ordering::SeqCst);
    }
}

/// Overrides the battery status detection for testing purposes with exclusive access.
pub fn set_test_battery_override(on_battery: bool) -> BatteryOverrideGuard {
    let guard = TEST_BATTERY_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    TEST_BATTERY_OVERRIDE.store(on_battery, Ordering::SeqCst);
    TEST_OVERRIDE_ACTIVE.store(true, Ordering::SeqCst);
    BatteryOverrideGuard { _guard: guard }
}

/// Returns whether the system is currently running on battery power.
///
/// Returns `true` if on battery or if the platform is known to be a battery-powered
/// device (e.g. mobile). Returns `false` if connected to AC/mains power or on
/// a desktop system without a battery.
#[must_use]
pub fn is_on_battery() -> bool {
    if TEST_OVERRIDE_ACTIVE.load(Ordering::SeqCst) {
        return TEST_BATTERY_OVERRIDE.load(Ordering::SeqCst);
    }

    detect_power_status()
}

/// Returns whether the system is connected to AC mains power.
#[must_use]
pub fn is_mains_powered() -> bool {
    !is_on_battery()
}

#[cfg(target_os = "macos")]
fn detect_power_status() -> bool {
    static CACHED: Mutex<Option<(bool, Instant)>> = Mutex::new(None);
    const CACHE_TTL: Duration = Duration::from_secs(3);

    if let Ok(guard) = CACHED.lock()
        && let Some((on_batt, timestamp)) = *guard
        && timestamp.elapsed() < CACHE_TTL
    {
        return on_batt;
    }

    let on_batt = check_macos_battery();
    if let Ok(mut guard) = CACHED.lock() {
        *guard = Some((on_batt, Instant::now()));
    }
    on_batt
}

#[cfg(target_os = "macos")]
fn check_macos_battery() -> bool {
    // Run `pmset -g batt`
    match std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "batt"])
        .output()
    {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout);
            text.contains("Battery Power")
        }
        _ => false,
    }
}

#[cfg(target_os = "windows")]
fn detect_power_status() -> bool {
    #[repr(C)]
    struct SystemPowerStatus {
        ac_line_status: u8,
        battery_flag: u8,
        battery_life_percent: u8,
        system_status_flag: u8,
        battery_life_time: u32,
        battery_full_life_time: u32,
    }

    extern "system" {
        fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
    }

    let mut status = SystemPowerStatus {
        ac_line_status: 255,
        battery_flag: 255,
        battery_life_percent: 255,
        system_status_flag: 0,
        battery_life_time: 0,
        battery_full_life_time: 0,
    };

    let ret = unsafe { GetSystemPowerStatus(&mut status) };
    if ret != 0 {
        // BatteryFlag: 128 means "No system battery" (e.g. desktop PC)
        if status.battery_flag & 128 != 0 {
            return false;
        }
        // ACLineStatus: 0 = Offline (on battery), 1 = Online (AC), 255 = Unknown
        if status.ac_line_status == 0 {
            return true;
        }
        if status.ac_line_status == 1 {
            return false;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn detect_power_status() -> bool {
    let power_supply = std::path::Path::new("/sys/class/power_supply");
    if !power_supply.exists() {
        return false;
    }

    if let Ok(entries) = std::fs::read_dir(power_supply) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("BAT") {
                let status_path = entry.path().join("status");
                if let Ok(status) = std::fs::read_to_string(status_path) {
                    if status.trim().eq_ignore_ascii_case("discharging") {
                        return true;
                    }
                }
            }
        }
    }
    false
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn detect_power_status() -> bool {
    // Phones and tablets are mobile battery devices
    true
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux",
    target_os = "android",
    target_os = "ios"
)))]
fn detect_power_status() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_override() {
        {
            let _guard = set_test_battery_override(true);
            assert!(is_on_battery());
            assert!(!is_mains_powered());
        }
        {
            let _guard = set_test_battery_override(false);
            assert!(!is_on_battery());
            assert!(is_mains_powered());
        }
        assert!(!TEST_OVERRIDE_ACTIVE.load(Ordering::SeqCst));
    }

    #[test]
    fn test_platform_detection_does_not_panic() {
        let _ = is_on_battery();
        let _ = is_mains_powered();
    }
}
