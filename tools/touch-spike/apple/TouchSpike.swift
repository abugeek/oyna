// Throwaway test: can Oyna tell that two devices touched? See ../README.md.
import CoreBluetooth
import SwiftUI
#if os(iOS)
import CoreMotion
#endif

/// Broadcast as the service UUID: fixed prefix, device id (4 bytes),
/// has-motion (1), bump counter (1). iOS lets an app broadcast nothing else.
private let uuidPrefix = "6F796E61-544F-5543-8000-"

private func nowMs() -> Int64 { Int64(Date().timeIntervalSince1970 * 1000) }

final class TouchModel: NSObject, ObservableObject, CBCentralManagerDelegate, CBPeripheralManagerDelegate {
    enum Trial { case none, touch, falseAlarm }

    #if os(iOS)
    static let hasMotion = true
    private let motion = CMMotionManager()
    private var last: CMAcceleration?
    #else
    static let hasMotion = false
    #endif
    static let listening = "Listening"
    static let jerkMin = 0.12 // g between two 100 Hz samples

    @Published var status = "Starting Bluetooth…"
    @Published var peers: [(id: UInt32, text: String)] = []
    @Published var prompt = "Pick a test, or just touch the devices"
    @Published var result = ""
    @Published var flash = false
    @Published var touching = false
    @Published var trial = Trial.none

    private var detector = Detector(hasMotion: TouchModel.hasMotion)
    private let myId = UInt32.random(in: 1...UInt32.max)
    private var counter = 0
    private var lastBump: Int64 = 0
    private var central: CBCentralManager!
    private var peripheral: CBPeripheralManager!
    private var file: FileHandle?
    private var hits = 0
    private var hitThisRound = false
    private var run: Task<Void, Never>?

    override init() {
        super.init()
        openLog()
        log("start", String(format: "%08X", myId), TouchModel.hasMotion ? 1 : 0)
        central = CBCentralManager(delegate: self, queue: .main)
        peripheral = CBPeripheralManager(delegate: self, queue: .main)
        startMotion()
        Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in self?.refresh() }
    }

    // MARK: Bluetooth

    func centralManagerDidUpdateState(_ central: CBCentralManager) {
        log("bluetooth", central.state.rawValue)
        switch central.state {
        case .poweredOn:
            status = TouchModel.listening
            central.scanForPeripherals(withServices: nil, options: [CBCentralManagerScanOptionAllowDuplicatesKey: true])
        case .poweredOff: status = "Turn Bluetooth on"
        case .unauthorized: status = "Allow Bluetooth for Touch Test in Settings"
        case .unsupported: status = "This device has no Bluetooth LE"
        default: status = "Starting Bluetooth…"
        }
    }

    func peripheralManagerDidUpdateState(_ peripheral: CBPeripheralManager) {
        log("broadcaster", peripheral.state.rawValue)
        if peripheral.state == .poweredOn { advertise() }
    }

    func peripheralManagerDidStartAdvertising(_ peripheral: CBPeripheralManager, error: Error?) {
        if let error {
            status = "Can't broadcast: \(error.localizedDescription)"
            log("advertiseError", (error as NSError).code)
        } else {
            log("advertising", counter)
        }
    }

    private func advertise() {
        guard peripheral.state == .poweredOn else { return }
        peripheral.stopAdvertising()
        let tail = String(format: "%08X%02X%02X", myId, TouchModel.hasMotion ? 1 : 0, counter)
        peripheral.startAdvertising([CBAdvertisementDataServiceUUIDsKey: [CBUUID(string: uuidPrefix + tail)]])
    }

    func centralManager(_ central: CBCentralManager, didDiscover peripheral: CBPeripheral,
                        advertisementData: [String: Any], rssi: NSNumber) {
        for uuid in advertisementData[CBAdvertisementDataServiceUUIDsKey] as? [CBUUID] ?? [] {
            let text = uuid.uuidString
            guard text.hasPrefix(uuidPrefix), let tail = UInt64(text.dropFirst(uuidPrefix.count), radix: 16) else { continue }
            let id = UInt32(truncatingIfNeeded: tail >> 16)
            guard id != myId else { continue }
            let now = nowMs()
            let before = detector.peers[id]?.bumpAt
            let match = detector.peerSeen(id, hasMotion: (tail >> 8) & 0xff == 1, counter: Int(tail & 0xff),
                                          rssi: rssi.intValue, now)
            log("rssi", String(format: "%08X", id), rssi.intValue)
            if detector.peers[id]?.bumpAt != before { log("peerBump", String(format: "%08X", id)) }
            if let match { matched(match, now) }
        }
    }

    // MARK: Bump

    private func startMotion() {
        #if os(iOS)
        motion.accelerometerUpdateInterval = 0.01
        motion.startAccelerometerUpdates(to: .main) { [weak self] data, _ in
            guard let self, let a = data?.acceleration else { return }
            defer { self.last = a }
            guard let b = self.last else { return }
            let jerk = sqrt(pow(a.x - b.x, 2) + pow(a.y - b.y, 2) + pow(a.z - b.z, 2))
            if jerk > 0.04 { self.log("jerk", String(format: "%.2f", jerk)) }
            let now = nowMs()
            guard jerk >= Self.jerkMin, now - self.lastBump > 500 else { return }
            self.lastBump = now
            self.counter = (self.counter + 1) & 0xff
            self.log("bump", String(format: "%.2f", jerk))
            self.advertise()
            if let match = self.detector.ownBump(now) { self.matched(match, now) }
        }
        #endif
    }

    private func matched(_ id: UInt32, _ now: Int64) {
        let bump = max(detector.bumpAt ?? 0, detector.peers[id]?.bumpAt ?? 0)
        let first = min(detector.bumpAt ?? bump, detector.peers[id]?.bumpAt ?? bump)
        log("match", String(format: "%08X", id), detector.rssi(id, now) ?? 0, now - first)
        flash = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.9) { self.flash = false }
        switch trial {
        case .touch where touching && !hitThisRound:
            hitThisRound = true
            hits += 1
        case .falseAlarm: hits += 1
        default: break
        }
    }

    // MARK: Tests

    func startTouchTest() {
        begin(.touch) { [self] in
            for round in 1...10 {
                touching = false
                prompt = "Keep them apart"
                log("trial", "apart", round)
                try await Task.sleep(for: .seconds(3))
                hitThisRound = false
                touching = true
                prompt = "TOUCH NOW\n\(round) of 10"
                log("trial", "touch", round)
                try await Task.sleep(for: .seconds(2.5))
            }
            result = "Noticed \(hits) of 10 touches"
        }
    }

    func startFalseAlarmTest() {
        begin(.falseAlarm) { [self] in
            log("trial", "false", 0)
            for left in stride(from: 60, to: 0, by: -1) {
                prompt = "Shake, tap and move them.\nNever touch. \(left) s"
                try await Task.sleep(for: .seconds(1))
            }
            result = "\(hits) false alarms in 60 seconds"
        }
    }

    func stop() { run?.cancel() }

    private func begin(_ kind: Trial, _ body: @escaping () async throws -> Void) {
        trial = kind
        hits = 0
        result = ""
        run = Task { @MainActor in
            do { try await body() } catch { result = "Stopped" }
            if peers.isEmpty { result = "Lost the other device. Run it again." }
            touching = false
            trial = .none
            prompt = "Pick a test, or just touch the devices"
            log("trial", "end", hits)
        }
    }

    // MARK: Screen and log

    /// The big text: whatever stops a test comes first.
    var headline: String {
        if flash { return "Touched" }
        if trial != .none { return prompt }
        if status != TouchModel.listening { return status }
        return peers.isEmpty ? "Open Touch Test on another device" : prompt
    }

    private func refresh() {
        let now = nowMs()
        peers = detector.peers.keys.compactMap { id in
            detector.rssi(id, now).map { (id, String(format: "%08X", id) + "   \($0) dBm") }
        }.sorted { $0.id < $1.id }
    }

    private func openLog() {
        let dir = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("TouchSpike")
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let url = dir.appendingPathComponent("touch.csv")
        if !FileManager.default.fileExists(atPath: url.path) { FileManager.default.createFile(atPath: url.path, contents: nil) }
        file = try? FileHandle(forWritingTo: url)
        _ = try? file?.seekToEnd()
    }

    private func log(_ event: String, _ values: CustomStringConvertible...) {
        let line = ([String(nowMs()), event] + values.map(\.description)).joined(separator: ",") + "\n"
        try? file?.write(contentsOf: Data(line.utf8))
    }
}

@main
struct TouchSpikeApp: App {
    @StateObject private var model = TouchModel()

    var body: some Scene {
        WindowGroup {
            VStack(spacing: 20) {
                Text(model.status).foregroundStyle(.secondary)
                ForEach(model.peers, id: \.id) { Text($0.text).font(.title3.monospacedDigit()) }
                Spacer()
                Text(model.headline)
                    .font(.largeTitle.bold()).multilineTextAlignment(.center)
                Text(model.result).font(.title2)
                Spacer()
                if model.trial == .none {
                    Group {
                        Button("Test 10 touches") { model.startTouchTest() }
                        Button("Test false alarms (60 s)") { model.startFalseAlarmTest() }
                    }
                    .disabled(model.peers.isEmpty) // without a partner the result means nothing
                } else {
                    Button("Stop", role: .cancel) { model.stop() }
                }
            }
            .buttonStyle(.borderedProminent)
            .controlSize(.large)
            .padding(24)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(model.flash ? Color.teal : model.touching ? Color.orange.opacity(0.5) : Color.clear)
            .animation(.spring(duration: 0.4), value: model.flash)
            #if os(iOS)
            .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
            #else
            .frame(minWidth: 380, minHeight: 560)
            #endif
        }
    }
}
