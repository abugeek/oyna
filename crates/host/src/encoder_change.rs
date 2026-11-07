//! What an encoder change costs (Phase 3 plan 02 M2).
//!
//! A Desk/Game switch changes the frame rate and the bitrate, and the plan's
//! requirement is that it costs no keyframe and no reconnect. Not every change
//! can be that cheap: the encoder's input resource is registered at a fixed
//! size, so a geometry change has to rebuild it, and a preset change is not
//! something NVENC applies in place.
//!
//! The decision is here rather than in the Windows capture worker so it can be
//! tested without a GPU: the worker only carries it out.

/// The settings an encoder was built with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderSettings {
    /// Encoded width in pixels.
    pub width: u32,
    /// Encoded height in pixels.
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// Target bitrate in bits per second.
    pub bitrate_bps: u32,
    /// The quality profile: `true` is the quality preset, `false` the
    /// low-latency one.
    pub quality: bool,
}

impl EncoderSettings {
    /// Whether two settings describe the same encoder geometry.
    #[must_use]
    pub const fn same_geometry(&self, other: &Self) -> bool {
        self.width == other.width && self.height == other.height
    }
}

/// Why an encoder has to be rebuilt rather than reconfigured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebuildReason {
    /// The encoded size changed. The input resource is registered at a fixed
    /// size, so the encoder and its registration both have to be made again.
    Geometry,
    /// The quality profile changed. The preset is read at initialisation and
    /// NVENC does not apply a different one in place.
    Profile,
}

/// What to do to move from one set of settings to another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderChange {
    /// Nothing that reaches the encoder changed.
    Nothing,
    /// The frame rate or the rate control changed. The stream continues: the
    /// next frame is a P frame, so a viewer sees no keyframe.
    Reconfigure {
        /// The new frame rate.
        fps: u32,
        /// The new target bitrate.
        bitrate_bps: u32,
    },
    /// The encoder has to be made again, which costs a keyframe.
    Rebuild {
        /// Why.
        reason: RebuildReason,
    },
}

impl EncoderChange {
    /// Decides what moving from `current` to `target` costs.
    ///
    /// Geometry and profile are checked first because they are the expensive
    /// cases: a change that needs both a rebuild and a new bitrate is one
    /// rebuild, not a reconfigure followed by a rebuild.
    #[must_use]
    pub fn between(current: &EncoderSettings, target: &EncoderSettings) -> Self {
        if !current.same_geometry(target) {
            return Self::Rebuild {
                reason: RebuildReason::Geometry,
            };
        }
        if current.quality != target.quality {
            return Self::Rebuild {
                reason: RebuildReason::Profile,
            };
        }
        if current.fps == target.fps && current.bitrate_bps == target.bitrate_bps {
            return Self::Nothing;
        }
        Self::Reconfigure {
            fps: target.fps,
            bitrate_bps: target.bitrate_bps,
        }
    }

    /// Whether this change costs a keyframe.
    #[must_use]
    pub const fn costs_keyframe(&self) -> bool {
        matches!(self, Self::Rebuild { .. })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::{EncoderChange, EncoderSettings, RebuildReason};

    fn desk() -> EncoderSettings {
        EncoderSettings {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_bps: 20_000_000,
            quality: false,
        }
    }

    #[test]
    fn the_same_settings_change_nothing() {
        assert_eq!(
            EncoderChange::between(&desk(), &desk()),
            EncoderChange::Nothing
        );
        assert!(!EncoderChange::Nothing.costs_keyframe());
    }

    #[test]
    fn a_frame_rate_and_bitrate_change_is_a_reconfigure() {
        // The Desk/Game switch: 60 to 120 fps and a new bitrate, with the
        // stream continuing. This is the case the milestone exists for.
        let game = EncoderSettings {
            fps: 120,
            bitrate_bps: 40_000_000,
            ..desk()
        };
        assert_eq!(
            EncoderChange::between(&desk(), &game),
            EncoderChange::Reconfigure {
                fps: 120,
                bitrate_bps: 40_000_000
            }
        );
        assert!(!EncoderChange::between(&desk(), &game).costs_keyframe());
    }

    #[test]
    fn a_bitrate_only_change_is_a_reconfigure() {
        let target = EncoderSettings {
            bitrate_bps: 8_000_000,
            ..desk()
        };
        assert_eq!(
            EncoderChange::between(&desk(), &target),
            EncoderChange::Reconfigure {
                fps: 60,
                bitrate_bps: 8_000_000
            }
        );
    }

    #[test]
    fn a_frame_rate_only_change_is_a_reconfigure() {
        let target = EncoderSettings { fps: 30, ..desk() };
        assert_eq!(
            EncoderChange::between(&desk(), &target),
            EncoderChange::Reconfigure {
                fps: 30,
                bitrate_bps: 20_000_000
            }
        );
    }

    #[test]
    fn a_geometry_change_is_a_rebuild() {
        // The input resource is registered at a fixed size, so this cannot be
        // a reconfigure however small the change.
        let target = EncoderSettings {
            width: 1280,
            height: 720,
            ..desk()
        };
        let change = EncoderChange::between(&desk(), &target);
        assert_eq!(
            change,
            EncoderChange::Rebuild {
                reason: RebuildReason::Geometry
            }
        );
        assert!(change.costs_keyframe());
    }

    #[test]
    fn a_geometry_change_wins_over_a_bitrate_change() {
        // One rebuild, not a reconfigure followed by a rebuild: the geometry
        // is the expensive part and it subsumes the rest.
        let target = EncoderSettings {
            width: 1280,
            height: 720,
            bitrate_bps: 5_000_000,
            ..desk()
        };
        assert_eq!(
            EncoderChange::between(&desk(), &target),
            EncoderChange::Rebuild {
                reason: RebuildReason::Geometry
            }
        );
    }

    #[test]
    fn a_profile_change_is_a_rebuild() {
        // The preset is read at initialisation; NVENC does not swap it in
        // place, so asking for one would be refused rather than applied.
        let target = EncoderSettings {
            quality: true,
            ..desk()
        };
        assert_eq!(
            EncoderChange::between(&desk(), &target),
            EncoderChange::Rebuild {
                reason: RebuildReason::Profile
            }
        );
    }

    #[test]
    fn a_profile_change_wins_over_a_frame_rate_change() {
        let target = EncoderSettings {
            quality: true,
            fps: 120,
            ..desk()
        };
        assert_eq!(
            EncoderChange::between(&desk(), &target),
            EncoderChange::Rebuild {
                reason: RebuildReason::Profile
            }
        );
    }
}
