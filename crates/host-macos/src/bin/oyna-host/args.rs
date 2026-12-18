//! The command-line surface of the Rust Mac host.
//!
//! The flags are the Swift CLI's (`macos-host/Sources/OynaHostKit/HostOptions.swift`)
//! for everything this build serves, plus the engine's own switches, so rig
//! scripts and the documentation keep working:
//!
//! - the M2/M3 commands (`--list-displays`, `--encodetest`, `--selftest`,
//!   `--audiotest`);
//! - serving (`--port`, `--fps`, `--bitrate`, `--codec`, `--monitor`, ...);
//! - the device group (`--device-dir`, `--pair-device`, `--accept-pairing`,
//!   `--pair-typed`, `--accept-one-off`, `--list-devices`, `--revoke-device`);
//! - `--pairing-key-file` for old long-code viewers;
//! - `--mock-stream` to serve a clip when there is no display;
//! - audio (`--no-audio`, `--no-opus`, `--audio-bitrate`, `--audio-redundancy`).
//!
//! Parsing is separated from doing so the argument → engine-config mapping is
//! unit-tested without a display, a Keychain or a socket.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use oyna_device::HostAcceptor;
use oyna_host_engine::EngineConfig;
use oyna_host_macos::RateControl;
use oyna_host_macos::annexb::WireCodec;
use oyna_host_macos::prompter::PromptSwitches;

/// Low-latency macOS screen streaming host (Rust engine).
///
/// The bools are independent command-line switches, not one state machine.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Parser)]
#[command(name = "oyna-host", version, about, max_term_width = 100)]
pub struct Args {
    /// TCP port to listen on.
    #[arg(long, default_value_t = oyna_policy::DEFAULT_PORT)]
    pub port: u16,
    /// Address to bind.
    #[arg(long, default_value = "0.0.0.0")]
    pub bind: String,
    /// Maximum capture/encode frame rate.
    #[arg(long, default_value_t = 144)]
    pub fps: u32,
    /// Bitrate ceiling in kbps.
    #[arg(long, default_value_t = 20_000)]
    pub bitrate: u32,
    /// Codec to serve: auto (negotiate), h264, or hevc.
    #[arg(long, default_value = "auto")]
    pub codec: String,
    /// Rate control: quality (constant quality, default) or vbr.
    #[arg(long = "rc", default_value = "quality")]
    pub rate_control: String,
    /// Constant-quality target, 0.5 to 0.95.
    #[arg(long, default_value_t = 0.72)]
    pub quality: f64,
    /// Clamp the streamed width (default: native display).
    #[arg(long = "max-width", default_value_t = 0)]
    pub max_width: u32,
    /// Clamp the streamed height (default: native display).
    #[arg(long = "max-height", default_value_t = 0)]
    pub max_height: u32,
    /// Let clients switch the display refresh rate to the frame rate they ask
    /// for (default; the Swift host's behaviour).
    #[arg(long = "match-refresh", default_value_t = true)]
    pub match_refresh: bool,
    /// Never change the display refresh rate.
    #[arg(long = "no-match-refresh", default_value_t = false)]
    pub no_match_refresh: bool,
    /// Draw the pointer into the captured frames.
    #[arg(long = "show-cursor", default_value_t = false)]
    pub show_cursor: bool,
    /// Display index: 0 is the main display, n is the nth listed display.
    #[arg(long, default_value_t = 0)]
    pub monitor: usize,
    /// Host name shown to viewers and in the pairing prompt (default: the
    /// machine's host name).
    #[arg(long)]
    pub name: Option<String>,
    /// Keep this Mac's device identity and trusted devices here; viewers pair by
    /// comparing a code. Defaults to the menu-bar app's identity
    /// (~/Library/Application Support/oyna.abugeek.macos/device); a host never
    /// serves a plaintext session unless --allow-plaintext-loopback is given.
    #[arg(long = "device-dir")]
    pub device_dir: Option<PathBuf>,
    /// Test/rig only: serve a --mock-stream clip without TLS on 127.0.0.1.
    /// Refused for a real capture or a non-loopback bind.
    #[arg(long = "allow-plaintext-loopback", default_value_t = false)]
    pub allow_plaintext_loopback: bool,
    /// Keep the wrapping key in `wrapping.key` (mode 0600) instead of the login
    /// Keychain. For rigs, SSH and headless runs, where no one can approve the
    /// Keychain prompt; the Swift host writes and reads the same file.
    #[arg(long = "file-keystore", default_value_t = false)]
    pub file_keystore: bool,
    /// Open a device-pairing offer at startup for two minutes (needs --device-dir).
    #[arg(long = "pair-device", default_value_t = false)]
    pub pair_device: bool,
    /// Show this Mac's code and wait for the other device to type it.
    #[arg(long = "pair-typed", default_value_t = false)]
    pub pair_typed: bool,
    /// Accept the next comparison without asking (test rig only).
    #[arg(long = "accept-pairing", default_value_t = false)]
    pub accept_pairing: bool,
    /// Serve one-off requests with control without asking (test rig only).
    #[arg(long = "accept-one-off", default_value_t = false)]
    pub accept_one_off: bool,
    /// Print the trusted-device group for --device-dir and exit.
    #[arg(long = "list-devices", default_value_t = false)]
    pub list_devices: bool,
    /// Print this device's public key as hex and exit.
    #[arg(long = "print-public-key", default_value_t = false)]
    pub print_public_key: bool,
    /// Print each trusted device's public key (`name`, platform, hex) and exit.
    #[arg(long = "list-device-keys", default_value_t = false)]
    pub list_device_keys: bool,
    /// Trust a device public key (64 hex characters) as a paired device and
    /// exit. Rig/bootstrap only: the login-window helper uses it to accept the
    /// viewer whose key the user-session app already recorded.
    #[arg(long = "trust-key")]
    pub trust_key: Option<String>,
    /// Revoke a trusted device by name and exit.
    #[arg(long = "revoke-device")]
    pub revoke_device: Option<String>,
    /// Legacy pinned TLS identity; also creates the private key file if absent.
    #[arg(long = "pairing-key-file")]
    pub pairing_key_file: Option<String>,
    /// Simultaneous viewers, one capture and encoder each (default 4, max 8).
    #[arg(long = "max-viewers", default_value_t = 4)]
    pub max_viewers: usize,
    /// Ask at this Mac before serving each viewer.
    #[arg(long = "require-consent", default_value_t = false)]
    pub require_consent: bool,
    /// Viewers can watch but not control.
    #[arg(long = "view-only", default_value_t = false)]
    pub view_only: bool,
    /// Log injected input for diagnostics.
    #[arg(long = "log-input", default_value_t = false)]
    pub log_input: bool,
    /// Serve a clip written by --encodetest instead of capturing a display
    /// (mock displays and a synthetic tone; no Screen Recording grant needed).
    #[arg(long = "mock-stream")]
    pub mock_stream: Option<PathBuf>,
    /// Serve video without system audio.
    #[arg(long = "no-audio", default_value_t = false)]
    pub no_audio: bool,
    /// Offer PCM only, even to viewers that can decode Opus.
    #[arg(long = "no-opus", default_value_t = false)]
    pub no_opus: bool,
    /// Opus bitrate in kbps for viewers that negotiate Opus.
    #[arg(long = "audio-bitrate", default_value_t = oyna_host_engine::opus::DEFAULT_BITRATE_KBPS)]
    pub audio_bitrate: u32,
    /// Repeat the previous N Opus frames in each UDP audio datagram (0-3).
    #[arg(long = "audio-redundancy", default_value_t = 0)]
    pub audio_redundancy: u8,
    /// Print available displays and exit.
    #[arg(long = "list-displays", default_value_t = false)]
    pub list_displays: bool,
    /// Capture and encode for --seconds, writing an Annex-B file.
    #[arg(long, default_value_t = false)]
    pub selftest: bool,
    /// Capture system audio for --seconds and print frame and bitrate counts.
    #[arg(long, default_value_t = false)]
    pub audiotest: bool,
    /// Encode a synthetic pattern (no capture permission needed) and write a
    /// replayable clip.
    #[arg(long, default_value_t = false)]
    pub encodetest: bool,
    /// Duration in seconds for --selftest and --encodetest.
    #[arg(long, default_value_t = 5.0)]
    pub seconds: f64,
    /// Output file (default oyna-{selftest,encodetest}.{h264,h265}).
    #[arg(long)]
    pub out: Option<PathBuf>,
}

/// Which authentication path the host will serve on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Device TLS through `oyna-device`: trusted devices, pairing, one-off.
    /// This is the default, even without flags, and the only production path.
    Device,
    /// Pinned-code TLS for old viewers (`OPA1`), which upgrade to identities.
    PinnedCode,
    /// A `--mock-stream` clip on loopback without TLS, for the wire probe and
    /// rigs only. Never a real capture; refused for a non-loopback bind.
    MockPlaintext,
}

impl Args {
    /// Resolves the authentication path, refusing impossible combinations.
    ///
    /// # Errors
    ///
    /// A message for a flag that needs another one, for choosing both device
    /// TLS and the pinned-code identity, or for asking for plaintext without a
    /// mock stream on loopback.
    pub fn auth_mode(&self) -> Result<AuthMode, String> {
        if self.device_dir.is_some() && self.pairing_key_file.is_some() {
            return Err("choose --device-dir or --pairing-key-file, not both".to_owned());
        }
        if self.allow_plaintext_loopback {
            if self.device_dir.is_some() || self.pairing_key_file.is_some() {
                return Err(
                    "--allow-plaintext-loopback cannot be combined with --device-dir or \
                     --pairing-key-file"
                        .to_owned(),
                );
            }
            if self.mock_stream.is_none() {
                return Err(
                    "--allow-plaintext-loopback needs --mock-stream: a real display is never \
                     served without TLS"
                        .to_owned(),
                );
            }
            if !is_loopback(&self.bind) {
                return Err(format!(
                    "--allow-plaintext-loopback needs a loopback --bind (got {}); a plaintext \
                     listener must never be reachable from the network",
                    self.bind
                ));
            }
            return Ok(AuthMode::MockPlaintext);
        }
        if self.pairing_key_file.is_some() {
            for (flag, set) in [
                ("--pair-device", self.pair_device),
                ("--pair-typed", self.pair_typed),
                ("--accept-pairing", self.accept_pairing),
                ("--list-devices", self.list_devices),
                ("--revoke-device", self.revoke_device.is_some()),
            ] {
                if set {
                    return Err(format!(
                        "{flag} needs a device identity, not --pairing-key-file"
                    ));
                }
            }
            return Ok(AuthMode::PinnedCode);
        }
        // Secure by default: a host started with no identity flags uses the
        // menu-bar app's identity directory and serves TLS only. Device flags
        // (--pair-device, --list-devices, ...) apply to that same identity.
        Ok(AuthMode::Device)
    }

    /// The identity directory to open: the flag, or the app's default.
    #[must_use]
    pub fn effective_device_dir(&self) -> PathBuf {
        self.device_dir
            .clone()
            .unwrap_or_else(oyna_host_macos::keystore::default_device_dir)
    }

    /// The wire codec to serve, or `None` to negotiate whatever the viewer can
    /// decode (the Swift CLI's `auto`).
    ///
    /// # Errors
    ///
    /// A message for an unknown codec name.
    pub fn wire_codec(&self) -> Result<Option<WireCodec>, String> {
        match self.codec.to_ascii_lowercase().as_str() {
            "auto" => Ok(None),
            "h264" | "h.264" | "avc" => Ok(Some(WireCodec::H264)),
            "hevc" | "h265" | "h.265" => Ok(Some(WireCodec::Hevc)),
            other => Err(format!("invalid codec: {other} (use auto, h264 or hevc)")),
        }
    }

    /// The wire codec `--encodetest` and `--selftest` write; `auto` means H.264,
    /// exactly like the Swift host's `options.codec ?? .h264`.
    ///
    /// # Errors
    ///
    /// A message for an unknown codec name.
    pub fn file_codec(&self) -> Result<WireCodec, String> {
        Ok(self.wire_codec()?.unwrap_or(WireCodec::H264))
    }

    /// The rate control the capture backend should use.
    ///
    /// # Errors
    ///
    /// A message for an unknown rate-control name.
    pub fn rate_control(&self) -> Result<RateControl, String> {
        match self.rate_control.to_ascii_lowercase().as_str() {
            "quality" => Ok(RateControl::Quality),
            "vbr" => Ok(RateControl::Vbr),
            other => Err(format!(
                "invalid rate control: {other} (use quality or vbr)"
            )),
        }
    }

    /// Whether a viewer or the self test may change the display refresh rate.
    #[must_use]
    pub const fn match_refresh_enabled(&self) -> bool {
        self.match_refresh && !self.no_match_refresh
    }

    /// The rig shortcuts the terminal prompter answers with.
    #[must_use]
    pub const fn prompt_switches(&self) -> PromptSwitches {
        PromptSwitches {
            accept_pairing: self.accept_pairing,
            pair_typed: self.pair_typed,
            accept_one_off: self.accept_one_off,
        }
    }

    /// The engine settings this command line describes.
    ///
    /// `device` is set by the caller once the identity directory has opened;
    /// `instance_name` is resolved there too, because it needs the host name.
    ///
    /// # Errors
    ///
    /// A message when `--rc` is unknown.
    pub fn engine_config(
        &self,
        device: Option<Arc<HostAcceptor>>,
        instance_name: String,
    ) -> Result<EngineConfig, String> {
        let encode_quality = self.rate_control()? == RateControl::Quality;
        Ok(EngineConfig {
            bind: self.bind.clone(),
            port: self.port,
            fps: self.fps.max(1),
            bitrate_kbps: self.bitrate.max(1),
            monitor: self.monitor,
            max_viewers: self.max_viewers.clamp(1, 8),
            require_consent: self.require_consent,
            view_only: self.view_only,
            // A Mac with a screen has someone to approve a one-off visitor.
            headless: false,
            // Opus is offered when this Mac can encode it; the engine still asks
            // the source before advertising it.
            opus: !self.no_opus,
            audio_bitrate_kbps: self.audio_bitrate.max(6),
            audio_redundancy: self.audio_redundancy.min(3),
            encode_quality,
            log_input: self.log_input,
            pairing_key_file: self.pairing_key_file.clone(),
            device,
            approvals: None,
            instance_name,
            platform: "macos".to_owned(),
        })
    }
}

/// Whether a bind address can only be reached from this machine.
fn is_loopback(bind: &str) -> bool {
    matches!(bind, "127.0.0.1" | "localhost" | "::1" | "[::1]")
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    fn parse(arguments: &[&str]) -> Args {
        let mut argv = vec!["oyna-host"];
        argv.extend_from_slice(arguments);
        Args::try_parse_from(argv).expect("arguments parse")
    }

    #[test]
    fn defaults_match_the_swift_cli_and_the_engine() {
        let args = parse(&[]);
        assert_eq!(args.port, 5901);
        assert_eq!(args.bind, "0.0.0.0");
        assert_eq!(args.fps, 144);
        assert_eq!(args.bitrate, 20_000);
        assert_eq!(args.monitor, 0);
        assert_eq!(args.max_viewers, 4);
        assert_eq!(args.auth_mode().expect("auth"), AuthMode::Device);
        assert_eq!(args.wire_codec().expect("codec"), None);
        assert_eq!(args.file_codec().expect("codec"), WireCodec::H264);
        assert!(!args.require_consent);
        assert!(!args.view_only);
        assert!(!args.no_audio);
        assert_eq!(
            args.audio_bitrate,
            oyna_host_engine::opus::DEFAULT_BITRATE_KBPS
        );
        assert_eq!(args.audio_redundancy, 0);
    }

    #[test]
    fn the_audio_flags_reach_the_engine_config() {
        let args = parse(&[
            "--no-opus",
            "--audio-bitrate",
            "96",
            "--audio-redundancy",
            "9",
        ]);
        let config = args
            .engine_config(None, "Mac mini".to_owned())
            .expect("config");
        assert!(!config.opus, "--no-opus offers PCM only");
        assert_eq!(config.audio_bitrate_kbps, 96);
        assert_eq!(config.audio_redundancy, 3, "the protocol caps repeats at 3");
        assert!(parse(&["--no-audio"]).no_audio);
    }

    #[test]
    fn a_host_with_no_identity_flags_is_still_a_device_host() {
        let args = parse(&["--port", "5902", "--fps", "60", "--bitrate", "8000"]);
        assert_eq!(args.auth_mode().expect("auth"), AuthMode::Device);
        assert_eq!(
            args.effective_device_dir(),
            oyna_host_macos::keystore::default_device_dir(),
            "the default identity is the menu-bar app's directory"
        );
        assert_eq!(args.port, 5902);
        assert_eq!(args.fps, 60);
        assert_eq!(args.bitrate, 8_000);
    }

    #[test]
    fn plaintext_needs_a_mock_stream_on_loopback() {
        let real = parse(&["--allow-plaintext-loopback", "--bind", "127.0.0.1"]);
        let error = real
            .auth_mode()
            .expect_err("a real capture is never plaintext");
        assert!(error.contains("--mock-stream"), "{error}");

        let exposed = parse(&[
            "--allow-plaintext-loopback",
            "--mock-stream",
            "/tmp/clip.h264",
        ]);
        let error = exposed
            .auth_mode()
            .expect_err("a public plaintext listener");
        assert!(error.contains("loopback"), "{error}");

        let rig = parse(&[
            "--allow-plaintext-loopback",
            "--mock-stream",
            "/tmp/clip.h264",
            "--bind",
            "127.0.0.1",
        ]);
        assert_eq!(rig.auth_mode().expect("auth"), AuthMode::MockPlaintext);
    }

    #[test]
    fn device_tls_is_selected_by_the_identity_directory() {
        let args = parse(&["--device-dir", "/tmp/oyna-device", "--pair-device"]);
        assert_eq!(args.auth_mode().expect("auth"), AuthMode::Device);
        assert!(args.pair_device);
        assert_eq!(
            args.device_dir.as_deref(),
            Some(std::path::Path::new("/tmp/oyna-device"))
        );
    }

    #[test]
    fn the_pinned_code_identity_is_the_other_tls_mode() {
        let args = parse(&["--pairing-key-file", "/tmp/oyna.key"]);
        assert_eq!(args.auth_mode().expect("auth"), AuthMode::PinnedCode);
    }

    #[test]
    fn both_tls_modes_at_once_are_refused() {
        let args = parse(&[
            "--device-dir",
            "/tmp/d",
            "--pairing-key-file",
            "/tmp/oyna.key",
        ]);
        let error = args.auth_mode().expect_err("both modes");
        assert!(error.contains("not both"), "{error}");
    }

    #[test]
    fn refresh_matching_is_on_by_default_and_can_be_pinned() {
        assert!(
            parse(&[]).match_refresh_enabled(),
            "the Swift CLI matches refresh by default"
        );
        assert!(parse(&["--match-refresh"]).match_refresh_enabled());
        assert!(!parse(&["--no-match-refresh"]).match_refresh_enabled());
    }

    #[test]
    fn device_flags_use_the_default_identity() {
        for flag in [
            "--pair-device",
            "--pair-typed",
            "--accept-pairing",
            "--list-devices",
        ] {
            let args = parse(&[flag]);
            assert_eq!(
                args.auth_mode().expect(flag),
                AuthMode::Device,
                "{flag} applies to the default identity"
            );
        }
    }

    #[test]
    fn device_flags_with_the_pinned_code_are_refused() {
        for flag in [
            "--pair-device",
            "--pair-typed",
            "--accept-pairing",
            "--list-devices",
        ] {
            let args = parse(&[flag, "--pairing-key-file", "/tmp/oyna.key"]);
            let error = args.auth_mode().expect_err(flag);
            assert!(error.contains("device identity"), "{flag}: {error}");
        }
    }

    #[test]
    fn plaintext_cannot_be_combined_with_an_identity() {
        let args = parse(&[
            "--allow-plaintext-loopback",
            "--mock-stream",
            "/tmp/clip.h264",
            "--bind",
            "127.0.0.1",
            "--device-dir",
            "/tmp/oyna-device",
        ]);
        let error = args.auth_mode().expect_err("identity and plaintext");
        assert!(error.contains("cannot be combined"), "{error}");
    }

    #[test]
    fn revoking_with_the_pinned_code_is_refused() {
        let args = parse(&[
            "--revoke-device",
            "STUDIO-PC",
            "--pairing-key-file",
            "/tmp/oyna.key",
        ]);
        assert!(
            args.auth_mode()
                .expect_err("revoke")
                .contains("device identity")
        );
    }

    #[test]
    fn codec_names_are_case_insensitive_and_validate() {
        assert_eq!(
            parse(&["--codec", "HEVC"]).wire_codec().expect("codec"),
            Some(WireCodec::Hevc)
        );
        assert_eq!(
            parse(&["--codec", "h264"]).wire_codec().expect("codec"),
            Some(WireCodec::H264)
        );
        assert_eq!(
            parse(&["--codec", "auto"]).wire_codec().expect("codec"),
            None
        );
        assert!(parse(&["--codec", "av1"]).wire_codec().is_err());
    }

    #[test]
    fn rate_control_selects_the_encoder_preset() {
        assert_eq!(parse(&[]).rate_control().expect("rc"), RateControl::Quality);
        assert_eq!(
            parse(&["--rc", "vbr"]).rate_control().expect("rc"),
            RateControl::Vbr
        );
        assert!(parse(&["--rc", "cbr"]).rate_control().is_err());
    }

    #[test]
    fn the_engine_config_carries_every_switch() {
        let args = parse(&[
            "--port",
            "5903",
            "--monitor",
            "1",
            "--max-viewers",
            "99",
            "--require-consent",
            "--view-only",
            "--log-input",
            "--rc",
            "vbr",
        ]);
        let config = args
            .engine_config(None, "Mac mini".to_owned())
            .expect("config");
        assert_eq!(config.port, 5903);
        assert_eq!(config.monitor, 1);
        assert_eq!(config.max_viewers, 8, "the engine caps viewers at eight");
        assert!(config.require_consent);
        assert!(config.view_only);
        assert!(config.log_input);
        assert!(!config.encode_quality, "--rc vbr selects VBR");
        assert!(config.opus, "Opus is offered unless --no-opus is given");
        assert_eq!(config.instance_name, "Mac mini");
        assert_eq!(config.platform, "macos");
        assert!(config.device.is_none());
    }

    #[test]
    fn the_display_and_codec_flags_reach_the_backend() {
        let args = parse(&[
            "--codec",
            "hevc",
            "--show-cursor",
            "--quality",
            "0.9",
            "--mock-stream",
            "/tmp/clip.h265",
        ]);
        assert_eq!(args.file_codec().expect("codec"), WireCodec::Hevc);
        assert!(args.show_cursor);
        assert!((args.quality - 0.9).abs() < f64::EPSILON);
        assert_eq!(
            args.mock_stream.as_deref(),
            Some(std::path::Path::new("/tmp/clip.h265"))
        );
    }

    #[test]
    fn the_rig_switches_reach_the_prompter() {
        let switches =
            parse(&["--accept-pairing", "--pair-typed", "--accept-one-off"]).prompt_switches();
        assert!(switches.accept_pairing);
        assert!(switches.pair_typed);
        assert!(switches.accept_one_off);
    }
}
