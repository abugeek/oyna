import Dispatch
import Foundation
import XCTest
import OynaStreamCore
@testable import OynaHostKit

/// Records what the session asked and answers with a canned choice, standing in
/// for the menu-bar app's windows.
private final class FakePrompter: HostPrompter {
    var pairing: CorePairingChoice
    var viewer: ViewerDecision
    private(set) var pairRequests: [(confirmation: CoreConfirmation, peer: String)] = []
    private(set) var viewerRequests: [String] = []

    init(pairing: CorePairingChoice = .reject, viewer: ViewerDecision = .refuse) {
        self.pairing = pairing
        self.viewer = viewer
    }

    func pairRequest(_ confirmation: CoreConfirmation, peer: String) -> CorePairingChoice {
        pairRequests.append((confirmation, peer))
        return pairing
    }

    func viewerRequest(peer: String) -> ViewerDecision {
        viewerRequests.append(peer)
        return viewer
    }
}

/// `CorePairingChoice` carries a string, so compare by name instead of adding
/// Equatable to the core's public type.
private func describe(_ choice: CorePairingChoice) -> String {
    switch choice {
    case .acceptSaved: return "acceptSaved"
    case .acceptMine: return "acceptMine"
    case .acceptOnce: return "acceptOnce"
    case .reject: return "reject"
    case .showOnly: return "showOnly"
    case .enterCode(let digits): return "enterCode(\(digits))"
    }
}

private let confirmation = CoreConfirmation(digits: "123456", shapes: [0, 1, 2, 3], colors: [0, 0, 0, 0])

final class HostPrompterTests: XCTestCase {
    // MARK: - Fake prompter: the seam is what answers

    func testFakePrompterAcceptReachesThePairingPath() {
        let fake = FakePrompter(pairing: .acceptSaved)
        let choice = pairingChoice(fake, confirmation, peer: "10.1.2.3")

        XCTAssertEqual(describe(choice), "acceptSaved")
        XCTAssertEqual(fake.pairRequests.count, 1)
        XCTAssertEqual(fake.pairRequests.first?.peer, "10.1.2.3")
        XCTAssertEqual(fake.pairRequests.first?.confirmation.digits, "123456")

        fake.pairing = .acceptMine
        XCTAssertEqual(describe(pairingChoice(fake, confirmation, peer: "10.1.2.3")), "acceptMine")
    }

    func testFakePrompterRejectRejects() {
        let fake = FakePrompter(pairing: .reject)
        let choice = pairingChoice(fake, confirmation, peer: "10.1.2.3")

        XCTAssertEqual(describe(choice), "reject")
        XCTAssertEqual(fake.pairRequests.count, 1)
    }

    func testFakePrompterChoicesPassThroughUntouched() {
        let fake = FakePrompter(pairing: .showOnly)
        XCTAssertEqual(describe(pairingChoice(fake, confirmation, peer: "10.1.2.3")), "showOnly")

        fake.pairing = .enterCode("654321")
        XCTAssertEqual(describe(pairingChoice(fake, confirmation, peer: "10.1.2.3")), "enterCode(654321)")
        XCTAssertEqual(fake.pairRequests.count, 2)
    }

    func testFakePrompterAnswersTheViewerQuestion() {
        let fake = FakePrompter(viewer: .watchOnly)
        XCTAssertEqual(fake.viewerRequest(peer: "10.1.2.3"), .watchOnly)
        XCTAssertEqual(fake.viewerRequests, ["10.1.2.3"])
    }

    // MARK: - CommandLinePrompter: pairing

    func testPairingTimeoutRejectsWhenNothingIsTyped() {
        // Give this process an idle stdin so `readLine` blocks instead of
        // seeing end-of-file, then restore it. Nothing is ever written, so the
        // prompt has to time out rather than hold the session queue.
        let saved = dup(0)
        let idle = Pipe()
        dup2(idle.fileHandleForReading.fileDescriptor, 0)
        clearerr(stdin)
        defer {
            dup2(saved, 0)
            close(saved)
        }

        let prompter = CommandLinePrompter(pairingTimeout: 0.05)
        let started = Date()
        let choice = prompter.pairRequest(confirmation, peer: "10.1.2.3")
        let elapsed = Date().timeIntervalSince(started)

        XCTAssertEqual(describe(choice), "reject")
        XCTAssertGreaterThanOrEqual(elapsed, 0.04)
        XCTAssertLessThan(elapsed, 5)
    }

    func testAutoAcceptPairingAnswersWithoutReadingStdin() {
        XCTAssertEqual(describe(CommandLinePrompter(autoAcceptPairing: true)
            .pairRequest(confirmation, peer: "10.1.2.3")), "acceptSaved")
        XCTAssertEqual(describe(CommandLinePrompter(autoAcceptPairing: true, typedPairing: true)
            .pairRequest(confirmation, peer: "10.1.2.3")), "showOnly")
    }

    // MARK: - CommandLinePrompter: consent

    func testConsentTimeoutRefusesWithoutWaitingForTheDialog() {
        // A real dialog would block for 25 s; the injected runner stands in for
        // `osascript` so no dialog is ever shown.
        var scripts: [String] = []
        let prompter = CommandLinePrompter(consentTimeout: 0.05) { script in
            scripts.append(script)
            Thread.sleep(forTimeInterval: 5)
            return "button returned:Allow control"
        }

        let started = Date()
        let decision = prompter.viewerRequest(peer: "10.1.2.3")

        XCTAssertEqual(decision, .refuse)
        XCTAssertLessThan(Date().timeIntervalSince(started), 2)
        XCTAssertEqual(scripts.count, 1)
    }

    func testConsentParsesTheDialogButtons() {
        func decision(for answer: String) -> ViewerDecision {
            CommandLinePrompter(consentRunner: { _ in answer }).viewerRequest(peer: "10.1.2.3")
        }

        XCTAssertEqual(decision(for: "button returned:Allow control\n"), .control)
        XCTAssertEqual(decision(for: "button returned:Watch only\n"), .watchOnly)
        XCTAssertEqual(decision(for: "gave up:true\n"), .refuse)
        XCTAssertEqual(decision(for: ""), .refuse)
    }

    func testConsentScriptKeepsTheOriginalDialogText() {
        var script = ""
        let prompter = CommandLinePrompter(consentRunner: { received in
            script = received
            return "gave up:true"
        })
        _ = prompter.viewerRequest(peer: "10.1.2.3")

        XCTAssertTrue(script.contains("10.1.2.3 wants to view this screen."))
        XCTAssertTrue(script.contains("with title \"Oyna connection request\""))
        XCTAssertTrue(script.contains("buttons {\"Refuse\", \"Watch only\", \"Allow control\"}"))
        XCTAssertTrue(script.contains("default button \"Refuse\" cancel button \"Refuse\" giving up after 25"))
    }

    func testConsentHidesNonAddressCharacters() {
        var script = ""
        let prompter = CommandLinePrompter(consentRunner: { received in
            script = received
            return "gave up:true"
        })
        _ = prompter.viewerRequest(peer: "\" & $!#")

        XCTAssertFalse(script.contains("do shell script"))
        XCTAssertTrue(script.contains("A device wants to view this screen."))
    }

    func testAutoAcceptOneOffSkipsTheDialog() {
        var ran = false
        let prompter = CommandLinePrompter(autoAcceptOneOff: true, consentRunner: { _ in
            ran = true
            return ""
        })

        XCTAssertEqual(prompter.viewerRequest(peer: "10.1.2.3"), .control)
        XCTAssertFalse(ran)
    }
}
