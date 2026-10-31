// End-to-end smoke test of the generated Swift bindings. It acts as a native app:
// it implements the key store, runs two and three devices through pairing,
// introductions, revocation and unlock refusal, and reloads from disk.
// Run it with crates/core-ffi/scripts/swift-smoke.sh.

import CryptoKit
import Foundation

/// An in-memory stand-in for the Keychain.
final class MemoryKeyStore: PlatformKeyStore, @unchecked Sendable {
    let key = SymmetricKey(size: .bits256)
    var denyUnlock = false

    func seal(plaintext: Data) throws -> Data {
        guard let combined = try AES.GCM.seal(plaintext, using: key).combined else {
            throw KeyStoreFailure.Unavailable(detail: "no combined box")
        }
        return combined
    }

    func unseal(sealed: Data) throws -> Data {
        do {
            return try AES.GCM.open(try AES.GCM.SealedBox(combined: sealed), using: key)
        } catch {
            throw KeyStoreFailure.Rejected
        }
    }

    func authenticate(reason: String) throws {
        if denyUnlock { throw KeyStoreFailure.Denied }
    }
}

final class Events: DeviceEventListener, @unchecked Sendable {
    var seen: [DeviceEvent] = []
    func onEvent(event: DeviceEvent) { seen.append(event) }
}

func check(_ condition: Bool, _ message: String, line: Int = #line) {
    if !condition {
        print("FAILED (line \(line)): \(message)")
        exit(1)
    }
}

struct Device {
    let core: Core
    let keyStore: MemoryKeyStore
    let events: Events
    let dir: String
}

func makeDevice(_ name: String, platform: Platform) throws -> Device {
    let dir = NSTemporaryDirectory() + "oyna-smoke-" + UUID().uuidString
    let keyStore = MemoryKeyStore()
    let core = try Core(keyStore: keyStore, dataDir: dir, mode: .personal, deviceName: name, platform: platform)
    let events = Events()
    try core.setEventListener(listener: events)
    return Device(core: core, keyStore: keyStore, events: events, dir: dir)
}

let binding = Data(repeating: 7, count: 32)

/// Pairs `initiator` with `responder` by comparing, as two people would.
func pair(_ initiator: Device, _ responder: Device) throws {
    _ = try responder.core.openPairingOffer()
    let start = try initiator.core.beginPairingInitiator(channelBinding: binding)
    let answer = try responder.core.beginPairingResponder(channelBinding: binding, commit: start.message)
    guard let reveal = try start.session.handleMessage(message: answer.message) else {
        check(false, "initiator must reveal"); return
    }
    check(try answer.session.handleMessage(message: reveal) == nil, "responder sends nothing after the reveal")

    let shown = try start.session.confirmation()
    let other = try answer.session.confirmation()
    check(shown != nil && shown == other, "both screens show the same code and emblem")
    check(shown!.digits.count == 6, "six digits")
    check(shown!.emblemShapes.count == 4 && shown!.emblemColors.count == 4, "four emblem slots")

    let confirmA = try start.session.accept()
    _ = try answer.session.handleMessage(message: confirmA)
    let confirmB = try answer.session.accept()
    _ = try start.session.handleMessage(message: confirmB)

    _ = try initiator.core.finishPairing(session: start.session, kind: .personal, peerPlatform: responder.core.thisDevice().platform)
    _ = try responder.core.finishPairing(session: answer.session, kind: .personal, peerPlatform: initiator.core.thisDevice().platform)
}

func key(_ device: Device) -> Data { device.core.thisDevice().publicKey }

let ownPerms = Permissions(view: true, control: true, clipboard: true, files: true, cast: false, touchBack: false)
let viewOnly = Permissions(view: true, control: false, clipboard: false, files: false, cast: false, touchBack: false)

do {
    let a = try makeDevice("Mac mini", platform: .macOs)
    let b = try makeDevice("Phone", platform: .android)
    let c = try makeDevice("Tablet", platform: .ios)

    // Identity
    check(a.core.thisDevice().deviceId.count == 16, "device id is 16 bytes")
    check(key(a) != key(b), "devices have distinct keys")

    // Pairing by comparison; both sides store the other with every permission.
    try pair(a, b)
    check(try a.core.allows(publicKey: key(b), permissions: ownPerms), "A trusts B with everything")
    check(try b.core.allows(publicKey: key(a), permissions: ownPerms), "B trusts A with everything")
    check(a.events.seen.count == 1, "the listener heard about the pairing")

    // A second pairing, then introductions: B learns of C through A.
    try pair(a, c)
    try b.core.setPermissions(publicKey: key(a), permissions: viewOnly)
    let records = try a.core.recordsFor(peerKey: key(b))
    check(records.count == 1, "one introduction: C")
    let introduced = try b.core.applyRecord(record: records[0])
    check(introduced != nil, "B applies the introduction")
    let tabletOnB = try b.core.trustedDevices().first { $0.publicKey == key(c) }
    check(tabletOnB?.permissions == viewOnly, "C inherits what B grants A")
    check(tabletOnB?.introducedBy == key(a), "C is marked as introduced by A")
    check(b.events.seen.contains { if case .introduced = $0 { return true } else { return false } },
          "B's listener got the notice with Undo")

    // Revocation spreads and sticks.
    let revocation = try a.core.revoke(publicKey: key(c))
    check(try !a.core.allows(publicKey: key(c), permissions: viewOnly), "A no longer trusts C")
    check(try a.core.isRevoked(publicKey: key(c)), "A remembers the revocation")
    _ = try b.core.applyRecord(record: revocation)
    check(try !b.core.allows(publicKey: key(c), permissions: viewOnly), "B dropped C too")

    // The unlock prompt gates adding and removing trust.
    a.keyStore.denyUnlock = true
    do {
        _ = try a.core.revoke(publicKey: key(b))
        check(false, "revoke must need the unlock")
    } catch CoreError.Denied {
        // expected
    }
    a.keyStore.denyUnlock = false
    check(try a.core.allows(publicKey: key(b), permissions: viewOnly), "B is still trusted after a declined unlock")

    // A wrong typed code is refused and closes the session.
    let d = try makeDevice("Laptop", platform: .windows)
    let e = try makeDevice("Study PC", platform: .windows)
    _ = try e.core.openPairingOffer()
    let start = try d.core.beginPairingInitiator(channelBinding: binding)
    let answer = try e.core.beginPairingResponder(channelBinding: binding, commit: start.message)
    let reveal = try start.session.handleMessage(message: answer.message)!
    _ = try answer.session.handleMessage(message: reveal)
    do {
        _ = try start.session.enterCode(digits: "abcdef")
        check(false, "a wrong code must be refused")
    } catch CoreError.Pairing {
        // expected
    }

    // Reloading from disk keeps the identity and the trusted devices.
    let reloaded = try Core(keyStore: a.keyStore, dataDir: a.dir, mode: .personal, deviceName: "Mac mini", platform: .macOs)
    check(reloaded.thisDevice().publicKey == key(a), "same identity after a reload")
    check(try reloaded.trustedDevices().count == a.core.trustedDevices().count, "same trusted devices after a reload")

    // Sealed data from another key store is never replaced.
    do {
        _ = try Core(keyStore: MemoryKeyStore(), dataDir: a.dir, mode: .personal, deviceName: "Mac mini", platform: .macOs)
        check(false, "a different wrapping key must be refused")
    } catch {
        // expected
    }

    print("swift smoke: OK (core \(coreVersion()))")
} catch {
    print("FAILED: unexpected error \(error)")
    exit(1)
}
