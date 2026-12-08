import Foundation

/// Where the login-window helper keeps its identity (plan 02): root-owned, so
/// the user session cannot read or replace it.
public let loginWindowDeviceDirectory = "/Library/Application Support/Oyna/loginwindow"

/// The helper's fixed port. The user-session host keeps 5901.
public let loginWindowPort: UInt16 = 5902

public struct HostOptions {
    public static let defaultPort: UInt16 = 5901

    /// Explicit because the implicit memberwise init is internal, and the app
    /// builds options field by field rather than through the flag parser.
    public init() {}

    public var port: UInt16 = Self.defaultPort
    /// Maximum negotiated rate. The client's request is capped by this; a
    /// desktop session still asks for 60 by default.
    public var fps: Int = 144
    public var bitrateKbps: Int = 20_000
    /// 0 means "native display size"; the client's request is clamped to it.
    public var maxWidth: Int = 0
    public var maxHeight: Int = 0
    /// nil lets each client negotiate (HEVC when it can decode it, H.264 otherwise).
    public var codec: VideoCodec?
    // VBR keeps the low-latency VideoToolbox encoder and its zero-frame-delay
    // path; constant quality falls back to the AVE encoder, which rejects
    // MaxFrameDelayCount and PrioritizeEncodingSpeedOverQuality on this Mac.
    public var rateControl: RateControl = .vbr
    /// Constant-quality target used by `.quality`; 0.5 is efficient, 0.95 is
    /// visually lossless for most desktop content.
    public var qualityFactor: Double = 0.72
    /// Allow a client that sets hello flag bit 0 to switch the main display to
    /// the requested refresh rate. The switch is persistent, like the display
    /// resolution, and is skipped when the current rate already matches.
    public var matchRefresh: Bool = true
    /// Pace <=60 fps capture on a dedicated queue with copied duplicate
    /// buffers. Experimental until it passes a live encoded-FPS check.
    public var steadyCadence: Bool = false
    public var showCursor: Bool = false
    /// Opus target bitrate in kbps for clients that negotiate Opus.
    public var audioBitrateKbps: Int = 192
    /// Previous Opus frames repeated in each UDP audio datagram (0-3).
    public var audioRedundancy: Int = 0
    /// Offer only PCM audio, even to clients that can decode Opus.
    public var disableOpus: Bool = false
    public var selftest: Bool = false
    public var encodeTest: Bool = false
    public var seconds: Double = 5
    public var outPath: String = "oyna-selftest.h264"
    public var listDisplays: Bool = false
    public var pairingKeyFile: String?
    /// Device identity/trust directory; enables paired-device sessions.
    public var deviceDir: String?
    /// Open a pairing offer at startup for two minutes.
    public var pairDevice: Bool = false
    /// Accept the next comparison without asking; for the test rig only.
    public var acceptPairing: Bool = false
    /// Accept one-off requests without asking; for the test rig only.
    public var acceptOneOff: Bool = false
    /// Run as the login-window helper (plan 02): a root LaunchAgent in the
    /// `LoginWindow` session, serving on its own port with its own identity
    /// and no local prompts (a login window has nobody to click one).
    public var loginWindow: Bool = false
    /// Print this device's public key and exit. The privileged installer uses
    /// it to learn the helper identity it just created.
    public var printPublicKey: Bool = false
    /// Import this hex advertising key before opening the identity (plan 02;
    /// the privileged installer runs it in the helper's directory).
    public var importAdvertisingKey: String?
    /// Seal the identity with the file wrapping key instead of the Keychain.
    /// The login-window helper has no user Keychain at the login screen, so its
    /// identity must be openable by root alone.
    public var fileKeystore: Bool = false
    /// Send the introductions a trusted viewer has not seen yet. Signing them
    /// needs an unlocked identity, and the Keychain store asks for the account
    /// password — on the host's screen, where the person driving the session
    /// may not be, and which the session itself cannot click. Off by default;
    /// the file store authenticates without asking, so it always introduces.
    public var introduceDevices: Bool = false
    /// Show the code and wait for the other device to type it.
    public var pairTyped: Bool = false
    /// Print the trusted-device group and exit.
    public var listDevices: Bool = false
    /// Revoke a trusted device by name and exit.
    public var revokeDevice: String?
    /// Simultaneous viewers. Each runs its own capture and encoder.
    public var maxViewers: Int = 4
    /// Ask the person at this Mac before serving each viewer.
    public var requireConsent: Bool = false
    /// Every viewer can watch but not control, whatever the prompt says.
    public var viewOnly: Bool = false
    /// Diagnostics for remote input. Logs that an event arrived and whether it
    /// could be posted, never the key itself: a session may be typing a
    /// password, and plan 13 rule 8 keeps anything that identifies a person out
    /// of a log. Off by default; the login-window spike turns it on.
    public var logInput: Bool = false
    public var mockStream: String?
    /// Directory for debug frames written when capture goes still. Measurement
    /// harness only (07-M0); the frames are what SSIM is scored against.
    public var dumpFrameOnIdle: String?
    /// Plan 05 S1: create a private `CGVirtualDisplay` at this logical size and
    /// keep it for the process lifetime. Off by default; the SPI is private.
    public var virtualDisplay: VirtualDisplaySize?
    /// 2 = Retina backing (default), 1 = 1x.
    public var virtualDisplayScale: Int = 2
    /// Plan 05 S1: run the virtual-display measurement suite and exit.
    public var virtualDisplaySelfTest: Bool = false
    public var serviceName: String?
    public var help: Bool = false

    public static let usage = """
    oyna-host \(hostVersion) — low-latency macOS screen streaming host

    Usage:
      oyna-host [options]

    Options:
      --port N            TCP port to listen on (default 5901)
      --name NAME         host name shown in nearby-host discovery
      --fps N             maximum capture/encode frame rate (default 144)
      --bitrate N         bitrate ceiling in kbps (default 20000)
      --codec NAME        auto (default), h264, or hevc
      --rc NAME           quality (default) or vbr
      --quality N         constant-quality target 0.5...0.95 (default 0.72)
      --max-width N       clamp the streamed width (default: native display)
      --max-height N      clamp the streamed height (default: native display)
      --match-refresh     let clients switch the display refresh rate (default)
      --no-match-refresh  never change the display refresh rate
      --steady-cadence    pace <=60 fps capture on a dedicated encode queue
      --show-cursor       draw the pointer into the captured frames
      --audio-bitrate N   Opus bitrate in kbps for clients that negotiate it (default 192)
      --audio-redundancy N  repeat the previous N Opus frames in each UDP audio datagram, 0-3 (default 0)
      --no-opus           offer only PCM audio
      --hide-cursor       do not capture the pointer (default)
      --list-displays     print available displays and exit
      --pairing-key-file PATH  enable TLS 1.3 pairing; create a private key file if absent
      --device-dir PATH   keep this Mac's device identity and trusted devices here;
                          viewers pair by comparing a code, no long code needed
                          (one of --device-dir / --pairing-key-file is required:
                          a plaintext listener is no longer allowed, plan 13 SEC2)
      --pair-device       open a device-pairing offer at startup for two minutes
      --accept-pairing    accept the next comparison without asking (test rig only)
      --accept-one-off    serve one-off requests without approval (test rig only)
      --login-window      run as the login-window helper: port 5902, identity in
                          /Library/Application Support/Oyna/loginwindow, no local prompts
      --print-public-key  print this device's public key for --device-dir and exit
      --file-keystore     seal the identity with a 0600 file key, not the Keychain
                          (the login-window helper always uses it)
      --introduce-devices sign and send the trust records a viewer has not seen;
                          the Keychain store asks the person at this Mac to
                          unlock, so this is off by default
      --import-advertising-key HEX  store the Mac's advertising key in
                          --device-dir before creating the identity (plan 02)
      --pair-typed        show the code and wait for the other device to type it
      --list-devices      print the trusted-device group for --device-dir and exit
      --revoke-device NAME  revoke a trusted device by name and exit
      --max-viewers N     simultaneous viewers, one capture+encoder each (default 4, max 8)
      --require-consent   ask at this Mac before serving each viewer
      --view-only         viewers can watch but not control
      --log-input         log remote-input arrival and posting (never key content)
      --mock-stream PATH  replay an encodetest clip, synthetic stereo audio, and mock displays
      --virtual-display WxH  create a private CGVirtualDisplay at WxH logical points
                             and hold it for the process lifetime (plan 05 S1; Developer ID only)
      --virtual-display-scale N  2 = Retina backing (default), 1 = 1x
      --virtual-display-selftest  run the plan 05 S1 measurement suite and exit
      --dump-frame-on-idle DIR  write a PNG of the captured source frame each time
                          capture goes still (measurement only)
      --selftest          capture and encode for --seconds, write an Annex-B file
      --encodetest        encode a synthetic pattern (no capture permission)
      --seconds N         selftest duration in seconds (default 5)
      --out PATH          output file (default oyna-{selftest,encodetest}.{h264,h265})
      --help              show this help

    Permissions:
      Screen Recording is required for capture, Accessibility for remote input.
      Grant both to the terminal you launch this from (or to the binary).

    The client connects with the OynaStream Video v1 protocol and receives
    H.264 or HEVC Annex-B access units plus a 12-byte pts/keyframe prefix.
    The host advertises _oyna._tcp on Bonjour so the Windows app can
    find it without typing an IP address.
    """

    public static func parse(_ arguments: [String]) throws -> HostOptions {
        var options = HostOptions()
        var index = 1

        func nextValue(_ flag: String) throws -> String {
            index += 1
            guard index < arguments.count else {
                throw HostError.unsupported("missing value for \(flag)")
            }
            return arguments[index]
        }

        while index < arguments.count {
            let argument = arguments[index]
            switch argument {
            case "--name":
                let value = try nextValue(argument)
                guard !value.isEmpty, value.utf8.count <= 63 else { throw HostError.unsupported("host name must be 1...63 UTF-8 bytes") }
                options.serviceName = value
            case "--port":
                let value = try nextValue(argument)
                guard let port = UInt16(value), port > 0 else {
                    throw HostError.unsupported("invalid port: \(value)")
                }
                options.port = port
            case "--fps":
                let value = try nextValue(argument)
                guard let fps = Int(value), fps > 0, fps <= 240 else {
                    throw HostError.unsupported("invalid fps: \(value)")
                }
                options.fps = fps
            case "--bitrate":
                let value = try nextValue(argument)
                guard let bitrate = Int(value), bitrate >= 500 else {
                    throw HostError.unsupported("invalid bitrate: \(value)")
                }
                options.bitrateKbps = bitrate
            case "--max-width":
                let value = try nextValue(argument)
                guard let width = Int(value), width >= 2 else {
                    throw HostError.unsupported("invalid width: \(value)")
                }
                options.maxWidth = width
            case "--max-height":
                let value = try nextValue(argument)
                guard let height = Int(value), height >= 2 else {
                    throw HostError.unsupported("invalid height: \(value)")
                }
                options.maxHeight = height
            case "--codec":
                let value = try nextValue(argument).lowercased()
                switch value {
                case "auto":
                    options.codec = nil
                case "h264", "h.264", "avc":
                    options.codec = .h264
                case "hevc", "h265", "h.265":
                    options.codec = .hevc
                default:
                    throw HostError.unsupported("invalid codec: \(value)")
                }
            case "--rc":
                let value = try nextValue(argument).lowercased()
                guard let mode = RateControl(rawValue: value) else {
                    throw HostError.unsupported("invalid rate control: \(value) (use vbr or quality)")
                }
                options.rateControl = mode
            case "--quality":
                let value = try nextValue(argument)
                guard let quality = Double(value), quality >= 0.5, quality <= 0.95 else {
                    throw HostError.unsupported("invalid quality: \(value) (use 0.5...0.95)")
                }
                options.qualityFactor = quality
            case "--match-refresh":
                options.matchRefresh = true
            case "--no-match-refresh":
                options.matchRefresh = false
            case "--steady-cadence":
                options.steadyCadence = true
            case "--audio-bitrate":
                let value = try nextValue(argument)
                guard let kbps = Int(value), (16...256).contains(kbps) else {
                    throw HostError.unsupported("invalid audio bitrate: \(value)")
                }
                options.audioBitrateKbps = kbps
            case "--audio-redundancy":
                let value = try nextValue(argument)
                guard let frames = Int(value), (0...3).contains(frames) else {
                    throw HostError.unsupported("invalid audio redundancy: \(value)")
                }
                options.audioRedundancy = frames
            case "--no-opus":
                options.disableOpus = true
            case "--show-cursor":
                options.showCursor = true
            case "--hide-cursor":
                options.showCursor = false
            case "--selftest":
                options.selftest = true
            case "--encodetest":
                options.encodeTest = true
            case "--seconds":
                let value = try nextValue(argument)
                guard let seconds = Double(value), seconds > 0, seconds <= 300 else {
                    throw HostError.unsupported("invalid duration: \(value)")
                }
                options.seconds = seconds
            case "--out":
                options.outPath = try nextValue(argument)
            case "--list-displays":
                options.listDisplays = true
            case "--pairing-key-file":
                options.pairingKeyFile = try nextValue(argument)
            case "--device-dir":
                options.deviceDir = try nextValue(argument)
            case "--pair-device":
                options.pairDevice = true
            case "--accept-pairing":
                options.acceptPairing = true
            case "--accept-one-off":
                options.acceptOneOff = true
            case "--login-window":
                options.loginWindow = true
                // Defaults the helper needs; an explicit flag still wins because
                // the loop below is parsed in order and these are assigned here.
                if !arguments.contains("--port") { options.port = loginWindowPort }
                if options.deviceDir == nil {
                    options.deviceDir = loginWindowDeviceDirectory
                }
                options.requireConsent = false
            case "--print-public-key":
                options.printPublicKey = true
            case "--file-keystore":
                options.fileKeystore = true
            case "--introduce-devices":
                options.introduceDevices = true
            case "--import-advertising-key":
                options.importAdvertisingKey = try nextValue(argument)
            case "--pair-typed":
                options.pairTyped = true
            case "--list-devices":
                options.listDevices = true
            case "--revoke-device":
                options.revokeDevice = try nextValue(argument)
            case "--pairing-pin":
                throw HostError.unsupported("--pairing-pin was removed because PIN pairing was not secure; use --pairing-key-file")
            case "--max-viewers":
                let value = try nextValue(argument)
                guard let count = Int(value), (1...8).contains(count) else {
                    throw HostError.unsupported("invalid viewer limit: \(value)")
                }
                options.maxViewers = count
            case "--require-consent":
                options.requireConsent = true
            case "--view-only":
                options.viewOnly = true
            case "--log-input":
                options.logInput = true
            case "--mock-stream":
                options.mockStream = try nextValue(argument)
            case "--virtual-display":
                let value = try nextValue(argument)
                guard let size = VirtualDisplaySize.parse(value) else {
                    throw HostError.unsupported("invalid virtual display size: \(value) (use WxH, e.g. 2560x1440)")
                }
                options.virtualDisplay = size
            case "--virtual-display-scale":
                let value = try nextValue(argument)
                guard let scale = Int(value), scale == 1 || scale == 2 else {
                    throw HostError.unsupported("invalid virtual display scale: \(value) (use 1 or 2)")
                }
                options.virtualDisplayScale = scale
            case "--virtual-display-selftest":
                options.virtualDisplaySelfTest = true
            case "--dump-frame-on-idle":
                options.dumpFrameOnIdle = try nextValue(argument)
            case "--help", "-h":
                options.help = true
            default:
                throw HostError.unsupported("unknown argument: \(argument)")
            }
            index += 1
        }
        if options.pairingKeyFile != nil && options.deviceDir != nil {
            throw HostError.unsupported("choose --pairing-key-file or --device-dir, not both")
        }
        return options
    }
}
