//! The macOS privacy grants the host needs (plan 09 M4).
//!
//! Both probes are preflight calls: they read this process's TCC state and never
//! prompt, so the engine can report a missing grant at startup without putting a
//! system dialog in front of someone who may be running the host headless. The
//! app shell owns the prompting calls (`CGRequestScreenCaptureAccess`,
//! `AXIsProcessTrustedWithOptions`).
//!
//! [`MacPermissions`] implements [`PermissionSource`] over
//! [`crate::sys::preflight_screen_recording`] and
//! [`crate::sys::accessibility_trusted`].

use oyna_host_engine::PermissionSource;

/// Screen Recording and Accessibility, probed without prompting.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacPermissions;

impl PermissionSource for MacPermissions {
    fn missing(&self) -> Vec<String> {
        let mut missing = Vec::with_capacity(2);
        if !crate::sys::preflight_screen_recording() {
            missing.push(
                "Screen Recording permission is missing: enable Oyna Host in System Settings > \
                 Privacy & Security > Screen Recording."
                    .to_owned(),
            );
        }
        if !crate::sys::accessibility_trusted() {
            missing.push(
                "Accessibility permission is missing: enable Oyna Host in System Settings > \
                 Privacy & Security > Accessibility."
                    .to_owned(),
            );
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The real probes run here on purpose: both are preflight reads, so the
    /// test proves they compile, call through to the frameworks, and never
    /// prompt or panic. The result itself depends on this machine's grants.
    #[test]
    fn preflight_reports_at_most_one_message_per_grant() {
        let missing = MacPermissions.missing();
        assert!(missing.len() <= 2);
        for message in &missing {
            assert!(
                message.contains("System Settings > Privacy & Security"),
                "{message}"
            );
        }
    }
}
