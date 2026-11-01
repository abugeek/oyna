import Foundation
import Testing
@testable import OynaStreamCore

/// Plan 14 PR2: a stranger's TXT record carries a rotating id and nothing
/// personal; the parser must accept exactly that and not invent the rest.
@Test func advertisementParsesOnlyTheKeysAHostPublishes() {
    let advertisement = HostAdvertisement(txt: [
        "rid": "d285b75879c2dbc8",
        "role": "loginwindow",
        "state": "noaccess",
        "ver": "1",
        // An old host's leftover keys must not make this record personal.
        "name": "abdullahs-mac-mini",
        "uuid": "8E1F",
        "codec": "h264,hevc",
    ])
    #expect(advertisement.rid == Data([0xd2, 0x85, 0xb7, 0x58, 0x79, 0xc2, 0xdb, 0xc8]))
    #expect(advertisement.role == "loginwindow")
    #expect(advertisement.isLoginWindow)
    #expect(advertisement.state == "noaccess")
    #expect(advertisement.needsPermission)
    #expect(advertisement.version == "1")
}

@Test func anEmptyOrBrokenRecordFallsBackToANeutralHost() {
    let empty = HostAdvertisement(txt: [:])
    #expect(empty.rid == nil)
    #expect(empty.role == "host")
    #expect(empty.state == "ready")
    #expect(!empty.isLoginWindow)
    #expect(!empty.needsPermission)

    // A malformed rid is not silently half-parsed.
    #expect(HostAdvertisement(txt: ["rid": "zz85b75879c2dbc8"]).rid == nil)
    #expect(HostAdvertisement(txt: ["rid": "d285"]).rid == nil)
    #expect(HostAdvertisement(txt: ["rid": ""]).rid == nil)
}

@Test func previousHostsWithNoRoleStillReadAsAHost() {
    let old = HostAdvertisement(txt: ["security": "pinned-tls13"])
    #expect(old.role == "host")
    #expect(old.state == "ready")
    #expect(old.rid == nil)
}
