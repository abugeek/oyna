import Foundation
import Testing
@testable import OynaStreamCore

struct DeviceHandoffTests {
    /// Same vector as `DeviceId::from_public_key` in `crates/core/src/identity.rs`.
    @Test func deviceIdMatchesTheCore() {
        let key = Data((0..<32).map { UInt8($0) })
        #expect(DeviceID.of(publicKey: key) == "630dcd2966c4336691125448bbb25b4f")
    }

    @Test func idFromCoreBytes() {
        let bytes = Data([0x63, 0x0d, 0xcd, 0x29, 0x66, 0xc4, 0x33, 0x66, 0x91, 0x12, 0x54, 0x48, 0xbb, 0xb2, 0x5b, 0x4f])
        #expect(DeviceID.of(deviceIdBytes: bytes) == "630dcd2966c4336691125448bbb25b4f")
        #expect(DeviceID.of(deviceIdBytes: Data([1, 2, 3])) == nil)
    }

    @Test func roundTrip() {
        let info = DeviceHandoff.userInfo(deviceID: "630dcd2966c4336691125448bbb25b4f", name: "Studio PC")
        let read = DeviceHandoff.read(type: DeviceHandoff.activityType, userInfo: info)
        #expect(read?.deviceID == "630dcd2966c4336691125448bbb25b4f")
        #expect(read?.name == "Studio PC")
    }

    @Test func rejectsOtherActivitiesAndBadIds() {
        let info = DeviceHandoff.userInfo(deviceID: "630dcd2966c4336691125448bbb25b4f", name: "x")
        #expect(DeviceHandoff.read(type: "com.example.other", userInfo: info) == nil)
        #expect(DeviceHandoff.read(type: DeviceHandoff.activityType, userInfo: ["device": "ABC"]) == nil)
        #expect(DeviceHandoff.read(type: DeviceHandoff.activityType, userInfo: nil) == nil)
        let upper = ["device": "630DCD2966C4336691125448BBB25B4F"]
        #expect(DeviceHandoff.read(type: DeviceHandoff.activityType, userInfo: upper) == nil)
    }
}
