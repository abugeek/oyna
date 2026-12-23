import Darwin
import Foundation
import XCTest
@testable import OynaHostKit

final class BonjourBrowserTests: XCTestCase {
    private var ipv4: Data {
        var address = sockaddr_in()
        address.sin_len = UInt8(MemoryLayout.size(ofValue: address))
        address.sin_family = sa_family_t(AF_INET)
        address.sin_addr.s_addr = inet_addr("192.0.2.1")
        return withUnsafeBytes(of: address) { Data($0) }
    }

    func testResolvedAddressesAndTXT() throws {
        var address = sockaddr_in6()
        address.sin6_len = UInt8(MemoryLayout.size(ofValue: address))
        address.sin6_family = sa_family_t(AF_INET6)
        address.sin6_addr = in6addr_loopback
        let ipv6 = withUnsafeBytes(of: address) { Data($0) }
        let txt = NetService.data(fromTXTRecord: [
            "name": Data("  Office  ".utf8), "rid": Data("0123456789abcdef".utf8),
            "role": Data("loginwindow".utf8)
        ])
        let result = try XCTUnwrap(BonjourEndpoint(instance: "Fallback", port: 5902,
                                                 addresses: [Data(), ipv6, ipv4], txt: txt))
        XCTAssertEqual(result.addresses, ["::1", "192.0.2.1"])
        XCTAssertEqual(result.name, "Office")
        XCTAssertEqual(result.role, "loginwindow")
        XCTAssertEqual(result.rid, "0123456789abcdef")
        XCTAssertEqual(result.security, "unknown")
    }

    func testInvalidAddressesAndPortsAreSkipped() {
        for length in 0..<ipv4.count {
            XCTAssertNil(BonjourEndpoint.numericAddress(ipv4.prefix(length)))
        }
        XCTAssertNil(BonjourEndpoint.numericAddress(Data([2, UInt8(AF_INET)])))
        XCTAssertNil(BonjourEndpoint(instance: "Test", port: 5901, addresses: [], txt: nil))
        for port in [-1, 0, 65536] {
            XCTAssertNil(BonjourEndpoint(instance: "Test", port: port, addresses: [ipv4], txt: nil))
        }
    }

    func testMissingOrInvalidTXTUsesServiceName() {
        let txt = NetService.data(fromTXTRecord: ["name": Data([0xff]), "role": Data()])
        for record in [nil, txt] {
            let host = BonjourEndpoint(instance: "Lab", port: 5901, addresses: [ipv4], txt: record)
            XCTAssertEqual(host?.name, "Lab")
            XCTAssertEqual(host?.role, "host")
            XCTAssertNil(host?.rid)
        }
    }
}
