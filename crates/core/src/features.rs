//! Feature access policy: the single source of truth for what each device
//! tier may do. See `docs/tasks/27-device-tiers-once-saved-my-devices/FEATURE_MATRIX.md`.

use serde::{Deserialize, Serialize};

use crate::trust::DeviceKind;

/// A capability or cross-device feature governed by the tier policy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    ScreenView,
    RemoteControl,
    SessionClipboard,
    SessionFiles,
    Drop,
    WakeOnLan,
    Trackpad,
    SecondDisplay,
    UniversalClipboard,
    SharedPointer,
    Handoff,
    Webcam,
    Notifications,
    Find,
}

/// Whether a feature may proceed automatically, needs confirmation, or is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Access {
    Auto,
    Ask,
    Never,
}

/// How the sender and target devices can currently reach each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reach {
    Lan,
    Nearby,
    Relay,
}

/// Runtime conditions checked on top of the tier matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeatureContext {
    pub reach: Reach,
    pub sender_unlocked: bool,
    pub target_locked: bool,
}

/// Per-device feature toggles stored in the trust store.
///
/// Personal features remain gated on [`DeviceKind::Personal`] regardless of
/// which bits are set here, so flipping a switch can never widen a
/// [`DeviceKind::Saved`] device into personal behaviour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FeatureSwitches(u32);

impl FeatureSwitches {
    pub const NONE: Self = Self(0);
    pub const SESSION_CLIPBOARD: Self = Self(1 << 0);
    pub const SESSION_FILES: Self = Self(1 << 1);
    pub const DROP: Self = Self(1 << 2);
    pub const WAKE_ON_LAN: Self = Self(1 << 3);
    pub const TRACKPAD: Self = Self(1 << 4);
    pub const SECOND_DISPLAY: Self = Self(1 << 5);
    pub const UNIVERSAL_CLIPBOARD: Self = Self(1 << 6);
    pub const SHARED_POINTER: Self = Self(1 << 7);
    pub const HANDOFF: Self = Self(1 << 8);
    pub const WEBCAM: Self = Self(1 << 9);
    pub const NOTIFICATIONS: Self = Self(1 << 10);
    pub const FIND: Self = Self(1 << 11);

    const ALL_KNOWN_MASK: u32 = (1 << 12) - 1;

    /// Returns the default switches for a newly stored device of `kind`.
    #[must_use]
    pub const fn default_for(kind: DeviceKind) -> Self {
        match kind {
            DeviceKind::Personal => Self(Self::ALL_KNOWN_MASK),
            DeviceKind::Saved => {
                Self(Self::DROP.0 | Self::WAKE_ON_LAN.0 | Self::TRACKPAD.0 | Self::SECOND_DISPLAY.0)
            }
        }
    }

    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Rebuilds switches from stored bits; `None` if unknown bits are set.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Option<Self> {
        if bits & !Self::ALL_KNOWN_MASK == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    #[must_use]
    pub const fn from_bits_truncate(bits: u32) -> Self {
        Self(bits & Self::ALL_KNOWN_MASK)
    }

    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn set(&mut self, other: Self, enabled: bool) {
        if enabled {
            self.0 |= other.0;
        } else {
            self.0 &= !other.0;
        }
    }
}

/// Evaluates whether `feature` is allowed for a peer of `kind` under `ctx`
/// and per-device `switches`.
///
/// `kind == None` represents a stranger ("Just This Once" or "Everyone
/// nearby"): `ScreenView` and `RemoteControl` return `Auto` (for an active
/// Just This Once session), `Drop` returns `Ask` on LAN (for an open Everyone
/// nearby receive window), and all other features return `Never`.
#[must_use]
pub fn access(
    kind: Option<DeviceKind>,
    feature: Feature,
    ctx: &FeatureContext,
    switches: &FeatureSwitches,
) -> Access {
    if !ctx.sender_unlocked {
        return Access::Never;
    }

    if ctx.target_locked
        && matches!(
            feature,
            Feature::RemoteControl
                | Feature::SecondDisplay
                | Feature::Webcam
                | Feature::UniversalClipboard
        )
    {
        return Access::Never;
    }

    match feature {
        Feature::ScreenView | Feature::RemoteControl => {
            if ctx.reach == Reach::Nearby {
                Access::Never
            } else {
                Access::Auto
            }
        }
        Feature::SessionClipboard => match kind {
            Some(DeviceKind::Personal) if ctx.reach != Reach::Nearby => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach != Reach::Nearby
                    && switches.contains(FeatureSwitches::SESSION_CLIPBOARD) =>
            {
                Access::Auto
            }
            _ => Access::Never,
        },
        Feature::SessionFiles => match kind {
            Some(DeviceKind::Personal) if ctx.reach != Reach::Nearby => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach != Reach::Nearby
                    && switches.contains(FeatureSwitches::SESSION_FILES) =>
            {
                Access::Auto
            }
            _ => Access::Never,
        },
        Feature::Drop => match kind {
            Some(DeviceKind::Personal) if ctx.reach != Reach::Nearby => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach == Reach::Lan && switches.contains(FeatureSwitches::DROP) =>
            {
                Access::Ask
            }
            None if ctx.reach == Reach::Lan => Access::Ask,
            _ => Access::Never,
        },
        Feature::WakeOnLan => match kind {
            Some(DeviceKind::Personal) if ctx.reach != Reach::Nearby => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach != Reach::Nearby
                    && switches.contains(FeatureSwitches::WAKE_ON_LAN) =>
            {
                Access::Auto
            }
            _ => Access::Never,
        },
        Feature::Trackpad => match kind {
            Some(DeviceKind::Personal) if ctx.reach != Reach::Nearby => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach != Reach::Nearby && switches.contains(FeatureSwitches::TRACKPAD) =>
            {
                Access::Auto
            }
            _ => Access::Never,
        },
        Feature::SecondDisplay => match kind {
            Some(DeviceKind::Personal) if ctx.reach == Reach::Lan => Access::Auto,
            Some(DeviceKind::Saved)
                if ctx.reach == Reach::Lan
                    && switches.contains(FeatureSwitches::SECOND_DISPLAY) =>
            {
                Access::Auto
            }
            _ => Access::Never,
        },
        Feature::UniversalClipboard => {
            personal_switch(kind, *switches, FeatureSwitches::UNIVERSAL_CLIPBOARD, true)
        }
        Feature::SharedPointer => {
            if ctx.reach == Reach::Lan {
                personal_switch(kind, *switches, FeatureSwitches::SHARED_POINTER, true)
            } else {
                Access::Never
            }
        }
        Feature::Handoff => personal_switch(kind, *switches, FeatureSwitches::HANDOFF, true),
        Feature::Webcam => {
            if ctx.reach == Reach::Lan {
                personal_switch(kind, *switches, FeatureSwitches::WEBCAM, true)
            } else {
                Access::Never
            }
        }
        Feature::Notifications => {
            personal_switch(kind, *switches, FeatureSwitches::NOTIFICATIONS, true)
        }
        Feature::Find => personal_switch(kind, *switches, FeatureSwitches::FIND, true),
    }
}

const fn personal_switch(
    kind: Option<DeviceKind>,
    switches: FeatureSwitches,
    flag: FeatureSwitches,
    reach_ok: bool,
) -> Access {
    if reach_ok && matches!(kind, Some(DeviceKind::Personal)) && switches.contains(flag) {
        Access::Auto
    } else {
        Access::Never
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const LAN_UNLOCKED: FeatureContext = FeatureContext {
        reach: Reach::Lan,
        sender_unlocked: true,
        target_locked: false,
    };

    #[test]
    fn matrix_section_2_default_switches_by_tier() {
        let saved_defaults = FeatureSwitches::default_for(DeviceKind::Saved);
        let personal_defaults = FeatureSwitches::default_for(DeviceKind::Personal);
        let stranger_switches = FeatureSwitches::NONE;

        let table = [
            // (feature, stranger/None, Saved(default), Personal(default))
            (
                Feature::ScreenView,
                Access::Auto,
                Access::Auto,
                Access::Auto,
            ),
            (
                Feature::RemoteControl,
                Access::Auto,
                Access::Auto,
                Access::Auto,
            ),
            (
                Feature::SessionClipboard,
                Access::Never,
                Access::Never,
                Access::Auto,
            ),
            (
                Feature::SessionFiles,
                Access::Never,
                Access::Never,
                Access::Auto,
            ),
            (Feature::Drop, Access::Ask, Access::Ask, Access::Auto),
            (
                Feature::WakeOnLan,
                Access::Never,
                Access::Auto,
                Access::Auto,
            ),
            (Feature::Trackpad, Access::Never, Access::Auto, Access::Auto),
            (
                Feature::SecondDisplay,
                Access::Never,
                Access::Auto,
                Access::Auto,
            ),
            (
                Feature::UniversalClipboard,
                Access::Never,
                Access::Never,
                Access::Auto,
            ),
            (
                Feature::SharedPointer,
                Access::Never,
                Access::Never,
                Access::Auto,
            ),
            (Feature::Handoff, Access::Never, Access::Never, Access::Auto),
            (Feature::Webcam, Access::Never, Access::Never, Access::Auto),
            (
                Feature::Notifications,
                Access::Never,
                Access::Never,
                Access::Auto,
            ),
            (Feature::Find, Access::Never, Access::Never, Access::Auto),
        ];

        for (feature, expected_none, expected_saved, expected_personal) in table {
            assert_eq!(
                access(None, feature, &LAN_UNLOCKED, &stranger_switches),
                expected_none,
                "stranger {feature:?}"
            );
            assert_eq!(
                access(
                    Some(DeviceKind::Saved),
                    feature,
                    &LAN_UNLOCKED,
                    &saved_defaults
                ),
                expected_saved,
                "saved {feature:?}"
            );
            assert_eq!(
                access(
                    Some(DeviceKind::Personal),
                    feature,
                    &LAN_UNLOCKED,
                    &personal_defaults
                ),
                expected_personal,
                "personal {feature:?}"
            );
        }
    }

    #[test]
    fn saved_switches_never_unlock_personal_features() {
        let all_bits = FeatureSwitches::default_for(DeviceKind::Personal);
        for feature in [
            Feature::UniversalClipboard,
            Feature::SharedPointer,
            Feature::Handoff,
            Feature::Webcam,
            Feature::Notifications,
            Feature::Find,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Saved), feature, &LAN_UNLOCKED, &all_bits),
                Access::Never,
                "Saved must never gain {feature:?} via switch bits"
            );
        }

        // Saved toggleable features respond to their switches.
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::SessionClipboard,
                &LAN_UNLOCKED,
                &FeatureSwitches::SESSION_CLIPBOARD
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::SessionFiles,
                &LAN_UNLOCKED,
                &FeatureSwitches::SESSION_FILES
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::Drop,
                &LAN_UNLOCKED,
                &FeatureSwitches::NONE
            ),
            Access::Never
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::WakeOnLan,
                &LAN_UNLOCKED,
                &FeatureSwitches::NONE
            ),
            Access::Never
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::Trackpad,
                &LAN_UNLOCKED,
                &FeatureSwitches::NONE
            ),
            Access::Never
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::SecondDisplay,
                &LAN_UNLOCKED,
                &FeatureSwitches::NONE
            ),
            Access::Never
        );
    }

    #[test]
    fn personal_per_device_switches_disable_matching_features() {
        let mut switches = FeatureSwitches::default_for(DeviceKind::Personal);
        switches.set(FeatureSwitches::NOTIFICATIONS, false);
        switches.set(FeatureSwitches::UNIVERSAL_CLIPBOARD, false);
        switches.set(FeatureSwitches::SHARED_POINTER, false);
        switches.set(FeatureSwitches::HANDOFF, false);
        switches.set(FeatureSwitches::WEBCAM, false);
        switches.set(FeatureSwitches::FIND, false);

        for feature in [
            Feature::Notifications,
            Feature::UniversalClipboard,
            Feature::SharedPointer,
            Feature::Handoff,
            Feature::Webcam,
            Feature::Find,
        ] {
            assert_eq!(
                access(
                    Some(DeviceKind::Personal),
                    feature,
                    &LAN_UNLOCKED,
                    &switches
                ),
                Access::Never,
                "disabled personal switch for {feature:?}"
            );
        }
    }

    #[test]
    fn lock_state_rules_from_section_3_1() {
        let all = FeatureSwitches::default_for(DeviceKind::Personal);
        let saved = FeatureSwitches::default_for(DeviceKind::Saved);

        // Sender locked -> every feature is refused.
        let sender_locked = FeatureContext {
            reach: Reach::Lan,
            sender_unlocked: false,
            target_locked: false,
        };
        for feature in [
            Feature::ScreenView,
            Feature::RemoteControl,
            Feature::SessionClipboard,
            Feature::SessionFiles,
            Feature::Drop,
            Feature::WakeOnLan,
            Feature::Trackpad,
            Feature::SecondDisplay,
            Feature::UniversalClipboard,
            Feature::SharedPointer,
            Feature::Handoff,
            Feature::Webcam,
            Feature::Notifications,
            Feature::Find,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Personal), feature, &sender_locked, &all),
                Access::Never,
                "sender locked must refuse {feature:?}"
            );
        }

        // Target locked: shared pointer, Drop, Find, Notifications, WakeOnLan still allowed;
        // RemoteControl, SecondDisplay, Webcam, UniversalClipboard refused.
        let target_locked = FeatureContext {
            reach: Reach::Lan,
            sender_unlocked: true,
            target_locked: true,
        };
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::SharedPointer,
                &target_locked,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::Drop,
                &target_locked,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Saved),
                Feature::Drop,
                &target_locked,
                &saved
            ),
            Access::Ask
        );
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::Find,
                &target_locked,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::Notifications,
                &target_locked,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::WakeOnLan,
                &target_locked,
                &all
            ),
            Access::Auto
        );

        for refused in [
            Feature::RemoteControl,
            Feature::SecondDisplay,
            Feature::Webcam,
            Feature::UniversalClipboard,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Personal), refused, &target_locked, &all),
                Access::Never,
                "target locked must refuse {refused:?}"
            );
        }
    }

    #[test]
    fn reach_rules_from_section_3_2() {
        let all = FeatureSwitches::default_for(DeviceKind::Personal);
        let saved = FeatureSwitches::default_for(DeviceKind::Saved);

        let nearby = FeatureContext {
            reach: Reach::Nearby,
            sender_unlocked: true,
            target_locked: false,
        };
        let relay = FeatureContext {
            reach: Reach::Relay,
            sender_unlocked: true,
            target_locked: false,
        };

        // Nearby (BLE): only UniversalClipboard, Handoff, Notifications, Find for Personal.
        for feature in [
            Feature::UniversalClipboard,
            Feature::Handoff,
            Feature::Notifications,
            Feature::Find,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Personal), feature, &nearby, &all),
                Access::Auto,
                "Nearby allows Personal {feature:?}"
            );
        }
        for feature in [
            Feature::Drop,
            Feature::SharedPointer,
            Feature::SecondDisplay,
            Feature::Trackpad,
            Feature::Webcam,
            Feature::ScreenView,
            Feature::RemoteControl,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Personal), feature, &nearby, &all),
                Access::Never,
                "Nearby refuses {feature:?}"
            );
        }

        // Relay:
        // - UniversalClipboard, Trackpad, Handoff, Notifications, Find: Yes
        // - Drop: My Devices only (Saved & None refused)
        // - SharedPointer, SecondDisplay, Webcam: No
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::UniversalClipboard,
                &relay,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(Some(DeviceKind::Personal), Feature::Drop, &relay, &all),
            Access::Auto
        );
        assert_eq!(
            access(Some(DeviceKind::Saved), Feature::Drop, &relay, &saved),
            Access::Never
        );
        assert_eq!(
            access(None, Feature::Drop, &relay, &FeatureSwitches::NONE),
            Access::Never
        );
        assert_eq!(
            access(Some(DeviceKind::Personal), Feature::Trackpad, &relay, &all),
            Access::Auto
        );
        assert_eq!(
            access(Some(DeviceKind::Saved), Feature::Trackpad, &relay, &saved),
            Access::Auto
        );
        assert_eq!(
            access(Some(DeviceKind::Personal), Feature::Handoff, &relay, &all),
            Access::Auto
        );
        assert_eq!(
            access(
                Some(DeviceKind::Personal),
                Feature::Notifications,
                &relay,
                &all
            ),
            Access::Auto
        );
        assert_eq!(
            access(Some(DeviceKind::Personal), Feature::Find, &relay, &all),
            Access::Auto
        );

        for no_relay in [
            Feature::SharedPointer,
            Feature::SecondDisplay,
            Feature::Webcam,
        ] {
            assert_eq!(
                access(Some(DeviceKind::Personal), no_relay, &relay, &all),
                Access::Never,
                "Relay refuses {no_relay:?}"
            );
        }
    }

    #[test]
    fn switches_round_trip_through_bits_and_json() {
        let saved = FeatureSwitches::default_for(DeviceKind::Saved);
        assert_eq!(FeatureSwitches::from_bits(saved.bits()), Some(saved));
        assert_eq!(FeatureSwitches::from_bits(1 << 31), None);

        let json = serde_json::to_string(&saved).unwrap();
        let decoded: FeatureSwitches = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, saved);
    }
}
