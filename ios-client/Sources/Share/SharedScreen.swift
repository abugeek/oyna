// The Simulator has none.
#if canImport(ScreenCaptureKit)
import dnssd
import OynaStreamCore
import ScreenCaptureKit

/// One time the screen is shared, from Apple's window until it ends. Who may
/// watch and all of the network is Rust (`crates/phone-host-ffi`); this turns
/// the pictures upright and encodes them for each viewer.
final class SharedScreen: NSObject, @unchecked Sendable {
    struct News: Sendable {
        enum What { case started, watched([String]), stopped, failed }
        let from: SharedScreen
        let what: What
    }

    /// Everything below belongs to this queue.
    let queue = DispatchQueue(label: "oyna.share", qos: .userInteractive)
    private let tell: @Sendable (News) -> Void
    private let phone: Phone
    private var host: PhoneHost?
    private var isOver = false
    private var encoders: [UInt64: PictureEncoder] = [:]
    private let turner = PictureTurner()
    private var picture: CVPixelBuffer?
    private var way = CGImagePropertyOrientation.up
    /// Which way the screen was when the engine learned its size.
    private var startedWide = false
    private var lastUs: UInt64 = 0
    private var lastShape = ""
    private var clock: DispatchSourceTimer?

    init(invited: Set<Data>, tell: @escaping @Sendable (News) -> Void) {
        self.tell = tell
        phone = Phone(invited: invited)
        super.init()
        phone.ready = { [weak self] in
            self?.queue.async { [weak self] in self?.send(changed: false, takenUs: Self.nowUs()) }
        }
        phone.watched = { [weak self] names in self?.say(.watched(names)) }
    }

    func invite(_ keys: Set<Data>) { phone.invite(keys) }

    func stop() { queue.async { self.end() } }

    // MARK: On the queue

    private func say(_ what: News.What) { tell(News(from: self, what: what)) }

    private func start(_ picture: CVPixelBuffer) {
        let size = Self.upright(picture, way)
        startedWide = size.width > size.height
        do {
            host = try PhoneHost.start(
                platform: phone, dataDir: CoreDevice.defaultDirectory().path, logFile: StoredData.shareLog.path,
                port: ScreenShare.port, width: UInt32(size.width), height: UInt32(size.height), nowUs: Self.nowUs())
        } catch {
            NSLog("[share] %@", "\(error)")
            end()
            return say(.failed)
        }
        // A still screen gives no new pictures, and someone may start watching.
        let clock = DispatchSource.makeTimerSource(queue: queue)
        clock.schedule(deadline: .now() + 0.1, repeating: 0.1)
        clock.setEventHandler { [weak self] in self?.send(changed: false, takenUs: Self.nowUs()) }
        clock.resume()
        self.clock = clock
        say(.started)
    }

    private func send(changed: Bool, takenUs: UInt64) {
        guard let host, let picture else { return }
        // Two pictures never have the same time, nor go back in it.
        let taken = max(takenUs, lastUs + 1)
        let wanted = host.wanted(nowUs: taken, changed: changed)
        encoders = encoders.filter { id, _ in wanted.contains { $0.id == id } }
        let due = wanted.filter(\.encode)
        guard !due.isEmpty else { return }
        lastUs = taken
        guard let upright = turner.turn(picture, way) else { return due.forEach { host.lost(id: $0.id) } }
        let isWide = CVPixelBufferGetWidth(upright) > CVPixelBufferGetHeight(upright)
        for stream in due {
            // Turning the phone turns the stream with it: a new size starts
            // with a keyframe, and the viewer goes on.
            let width = Int(isWide == startedWide ? stream.width : stream.height)
            let height = Int(isWide == startedWide ? stream.height : stream.width)
            var encoder = encoders[stream.id]
            if encoder?.width != width || encoder?.height != height {
                encoder = PictureEncoder(hevc: stream.hevc, width: width, height: height,
                                         bitrate: Int(stream.bitrateBps), fps: Int(stream.fps))
                encoders[stream.id] = encoder
            }
            guard let encoder else {
                host.lost(id: stream.id)
                continue
            }
            encoder.tune(bitrate: Int(stream.bitrateBps), fps: Int(stream.fps))
            encoder.encode(upright, takenUs: taken, keyframe: stream.keyframe) { [weak self] data, keyframe in
                if let data {
                    host.encoded(id: stream.id, data: data, keyframe: keyframe, takenUs: taken)
                } else {
                    host.lost(id: stream.id)
                    // iOS can take an encoder away; the next picture gets a new one.
                    guard let self else { return }
                    queue.async { self.encoders[stream.id] = nil }
                }
            }
        }
    }

    private func end() {
        isOver = true
        clock?.cancel()
        clock = nil
        host?.stop()
        host = nil
        encoders = [:]
        picture = nil
        phone.end()
    }

    private static func upright(_ picture: CVPixelBuffer, _ way: CGImagePropertyOrientation) -> (width: Int, height: Int) {
        let (width, height) = (CVPixelBufferGetWidth(picture), CVPixelBufferGetHeight(picture))
        return way == .left || way == .right ? (height, width) : (width, height)
    }

    private static func nowUs() -> UInt64 { us(CMClockGetTime(CMClockGetHostTimeClock())) }

    private static func us(_ time: CMTime) -> UInt64 {
        UInt64(max(time.convertScale(1_000_000, method: .default).value, 0))
    }
}

extension SharedScreen: SCStreamOutput, SCStreamDelegate {
    /// On `queue`.
    func stream(_ stream: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, !isOver, let picture = CMSampleBufferGetImageBuffer(sample) else { return }
        // On the sample itself, not among the frame information like the other keys.
        way = (CMGetAttachment(sample, key: SCStreamFrameInfo.videoOrientation.rawValue as CFString, attachmentModeOut: nil)
            as? NSNumber).flatMap { CGImagePropertyOrientation(rawValue: $0.uint32Value) } ?? .up
        let shape = "\(CVPixelBufferGetWidth(picture))x\(CVPixelBufferGetHeight(picture)) way \(way.rawValue)"
        if shape != lastShape {
            lastShape = shape
            DebugLog.write("share: \(shape)")
        }
        self.picture = picture
        if host == nil { start(picture) }
        let now = Self.nowUs(), taken = Self.us(CMSampleBufferGetPresentationTimeStamp(sample))
        // A stamp from another clock would put the picture minutes away.
        send(changed: true, takenUs: taken < now && now - taken < 250_000 ? taken : now)
    }

    /// The person stopped it from the status bar, or iOS did.
    func stream(_ stream: SCStream, didStopWithError error: any Error) {
        NSLog("[share] stopped: %@", "\(error)")
        say((error as? SCStreamError)?.code == .userStopped ? .stopped : .failed)
    }
}

/// What Rust asks of the phone. Called on its threads, never on the queue above.
private final class Phone: PhonePlatform, @unchecked Sendable {
    /// Set once, before the engine starts.
    var ready: @Sendable () -> Void = {}
    var watched: @Sendable ([String]) -> Void = { _ in }
    private let keys = KeychainKeyStore()
    private let lock = NSLock()
    private var invited: Set<Data>
    private var service: DNSServiceRef?

    init(invited: Set<Data>) { self.invited = invited }

    func invite(_ keys: Set<Data>) { lock.withLock { invited = keys } }

    func seal(plaintext: Data) -> Data? { try? keys.seal(plaintext: plaintext) }

    func unseal(sealed: Data) -> Data? { try? keys.unseal(sealed: sealed) }

    func advertise(name: String, port: UInt16, txt: Data) {
        lock.withLock {
            let error = txt.withUnsafeBytes {
                DNSServiceRegister(&service, 0, 0, name, "_oyna._tcp", nil, nil, port.bigEndian,
                                   UInt16($0.count), $0.baseAddress, nil, nil)
            }
            // A device that is asked to open the screen still gets here.
            if error != kDNSServiceErr_NoError { NSLog("[share] not findable: %d", error) }
        }
    }

    func isInvited(publicKey: Data) -> Bool { lock.withLock { invited.contains(publicKey) } }

    func streamReady() { ready() }
    func watchedBy(names: [String]) { watched(names) }

    func end() {
        lock.withLock {
            if let service { DNSServiceRefDeallocate(service) }
            service = nil
        }
    }
}
#endif
