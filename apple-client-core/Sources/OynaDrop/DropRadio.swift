import CoreBluetooth
import Foundation
import OynaStreamCore

/// Bluetooth, only to tell which device is near: it says who this device is, in
/// a way only its own devices can read, and hears the others. Nothing connects
/// and nothing is sent this way, and without it everything else works.
@MainActor
final class DropRadio: NSObject, @preconcurrency CBPeripheralManagerDelegate, @preconcurrency CBCentralManagerDelegate {
    private var speaker: CBPeripheralManager?
    private var listener: CBCentralManager?
    /// What to broadcast now; asked again when it runs out.
    private var beacon: (() -> DropBeacon)?
    private var renewal: Task<Void, Never>?
    private var heard: ((Data, Int) -> Void)?

    static var isAllowed: Bool { CBManager.authorization == .allowedAlways }
    static var isUndecided: Bool { CBManager.authorization == .notDetermined }

    /// False when Bluetooth is off or not allowed.
    var hears: Bool { listener?.state == .poweredOn }

    /// Broadcasts until `stop`. The first time, the system asks the person.
    func broadcast(_ beacon: @escaping () -> DropBeacon) {
        self.beacon = beacon
        if speaker == nil { speaker = CBPeripheralManager(delegate: self, queue: .main, options: [CBPeripheralManagerOptionShowPowerAlertKey: false]) }
        say()
    }

    func stop() {
        renewal?.cancel()
        beacon = nil
        speaker?.stopAdvertising()
        speaker = nil
    }

    func listen(_ heard: @escaping (Data, Int) -> Void) {
        self.heard = heard
        if listener == nil { listener = CBCentralManager(delegate: self, queue: .main, options: [CBCentralManagerOptionShowPowerAlertKey: false]) }
    }

    func stopListening() {
        heard = nil
        if listener?.state == .poweredOn { listener?.stopScan() }
        listener = nil
    }

    private func say() {
        renewal?.cancel()
        guard let speaker, speaker.state == .poweredOn, let next = beacon?() else { return }
        speaker.stopAdvertising()
        speaker.startAdvertising([CBAdvertisementDataServiceUUIDsKey: [CBUUID(data: next.uuid)]])
        renewal = Task { [weak self] in
            try? await Task.sleep(nanoseconds: UInt64(next.secondsLeft) * 1_000_000_000)
            if !Task.isCancelled { self?.say() }
        }
    }

    // MARK: What Bluetooth says, on the main queue

    func peripheralManagerDidUpdateState(_ peripheral: CBPeripheralManager) { say() }

    func centralManagerDidUpdateState(_ central: CBCentralManager) {
        guard central === listener, central.state == .poweredOn else { return }
        // Every reading counts, not only the first of each device.
        central.scanForPeripherals(withServices: nil, options: [CBCentralManagerScanOptionAllowDuplicatesKey: true])
    }

    func centralManager(_ central: CBCentralManager, didDiscover peripheral: CBPeripheral, advertisementData: [String: Any], rssi: NSNumber) {
        for uuid in advertisementData[CBAdvertisementDataServiceUUIDsKey] as? [CBUUID] ?? [] where uuid.data.count == 16 {
            heard?(uuid.data, rssi.intValue)
        }
    }
}
