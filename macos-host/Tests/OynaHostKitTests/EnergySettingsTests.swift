import XCTest
@testable import OynaHostKit

/// Plan 17 WK3: the energy check reads `pmset` and the one change needs root.
final class EnergySettingsTests: XCTestCase {
    private let fixture = """
        AC Power:
         Sleep On Power Button 1
         autorestartatconnect 0
         lowpowermode         0
         standby              0
         ttyskeepawake        1
         powernap             1
         displaysleep         10
         womp                 0
         networkoversleep     0
         sleep                0
         tcpkeepalive         1
         autorestart          1
         disksleep            10

        Battery Power:
         displaysleep         5
         womp                 1
         sleep                15
        """

    func testParsesTheACBlockAndIgnoresTheBatteryValue() {
        let settings = EnergySettings.parse(fixture)
        XCTAssertEqual(settings.wakeForNetworkOnAC, false, "a Mac mini lives on AC")
        XCTAssertEqual(settings.systemSleepMinutes, 0)
        XCTAssertEqual(settings.displaySleepMinutes, 10)
        XCTAssertFalse(settings.canWakeForNetwork)
        XCTAssertTrue(settings.summary.contains("is off"))
    }

    func testAWakeValueOnACIsReportedAsOn() {
        let on = fixture.replacingOccurrences(of: "womp                 0",
                                              with: "womp                 1")
        let settings = EnergySettings.parse(on)
        XCTAssertEqual(settings.wakeForNetworkOnAC, true)
        XCTAssertTrue(settings.canWakeForNetwork)
        XCTAssertTrue(settings.summary.contains("is on"))
    }

    func testUnparseableOutputDoesNotClaimTheSettingIsOn() {
        let settings = EnergySettings.parse("something else entirely")
        XCTAssertNil(settings.wakeForNetworkOnAC)
        XCTAssertFalse(settings.canWakeForNetwork, "unknown must never read as enabled")
    }

    private final class Runner: CommandRunning {
        var calls: [[String]] = []
        var output = ""

        func run(_ binary: URL, _ arguments: [String]) throws -> String {
            calls.append(arguments)
            if arguments.first == "-g" { return output }
            return ""
        }
    }

    func testTheChangeUsesPmsetAndReadsTheValueBack() throws {
        let runner = Runner()
        runner.output = fixture.replacingOccurrences(of: "womp                 0",
                                                     with: "womp                 1")
        let enabled = try EnergyChanger(runner: runner).setWakeForNetwork(true)
        XCTAssertTrue(enabled)
        XCTAssertEqual(runner.calls.first, ["-a", "womp", "1"])
        XCTAssertEqual(runner.calls.last, ["-g", "custom"])

        _ = try EnergyChanger(runner: runner).setWakeForNetwork(false)
        XCTAssertEqual(runner.calls[2], ["-a", "womp", "0"])
    }

    func testTheWireCarriesTheWakeRequestAndReply() throws {
        let request = PrivilegedRequest.setWakeForNetwork(enabled: true)
        XCTAssertEqual(try PrivilegedRequest.decoded(from: request.encoded()), request)
        let reply = PrivilegedReply.wakeForNetwork(enabled: true)
        XCTAssertEqual(try PrivilegedReply.decoded(from: reply.encoded()), reply)
    }
}
