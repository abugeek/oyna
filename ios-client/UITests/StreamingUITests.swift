import XCTest

@MainActor
final class StreamingUITests: XCTestCase {
    func testNearbyHostDiscovery() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = []
        app.launch()
        // Nearby devices sit below any saved ones; scroll only until one appears.
        // Plan 14 PR2: the row shows the host's neutral, rotating label
        // ("Mac · 7F2K"), not a personal name, so match the hint instead.
        let host = app.buttons.matching(NSPredicate(format: "label CONTAINS 'Found nearby'")).firstMatch
        for _ in 0..<5 where !host.waitForExistence(timeout: 2) { app.swipeUp() }
        XCTAssertTrue(host.waitForExistence(timeout: 10), app.debugDescription)
        // The label is "<service name>, Found nearby"; choosing it fills the
        // address field with that service name.
        let serviceName = host.label.components(separatedBy: ",").first ?? ""
        XCTAssertFalse(serviceName.isEmpty)
        host.tap()
        // Choosing a nearby device opens "Connect by address" with it filled in.
        let address = app.textFields["hostAddress"]
        for _ in 0..<4 where !address.exists { app.swipeUp() }
        XCTAssertEqual(address.value as? String, serviceName)
        // Plan 13 SEC1 removed the compatibility transport, so there is no
        // security picker to inspect; the secure path is the only one.
        XCTAssertFalse(app.buttons.containing(NSPredicate(format: "label CONTAINS 'Compatibility'")).firstMatch.exists)
        XCTAssertTrue(app.buttons["Pair with this host"].waitForExistence(timeout: 3), app.debugDescription)
    }

    func testPairedAudioClipboardDisplaysAndLandscape() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        // The device host opens a pairing offer; the app pairs by comparison
        // (auto-accepted on both sides here) and then streams as a trusted
        // device. This is the shipping path, not the retired long-code one.
        // Use the launch flag rather than the form button: earlier tests leave
        // saved hosts behind, which folds the address form away.
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "h264", "--diagnostics", "--udp", "--accept-pairing", "--pair-device"]
        app.launch()
        XCTAssertTrue(app.staticTexts["decodedFrames"].waitForExistence(timeout: 20), app.debugDescription)
        let audio = app.staticTexts["audioBuffers"]
        XCTAssertTrue(audio.waitForExistence(timeout: 10), app.debugDescription)
        expectation(for: NSPredicate(format: "label MATCHES 'Audio [1-9][0-9]* played.*'"), evaluatedWith: audio)
        waitForExpectations(timeout: 15)
        app.buttons["More"].tap()
        app.buttons["Clipboard"].tap()
        app.buttons["fetchClipboard"].tap()
        let clipboard = app.staticTexts["hostClipboardText"]
        expectation(for: NSPredicate(format: "label == 'Oyna mock clipboard'"), evaluatedWith: clipboard)
        waitForExpectations(timeout: 5)
        app.buttons["Copy to this device"].tap()
        app.buttons["Paste text to host clipboard"].tap()
        app.buttons["Done"].tap()
        app.buttons["More"].tap()
        app.buttons["Display"].tap()
        app.buttons["Mock secondary"].tap()
        let details = app.staticTexts["sessionDetails"]
        expectation(for: NSPredicate(format: "label BEGINSWITH 'Display 2'"), evaluatedWith: details)
        waitForExpectations(timeout: 10)
        app.buttons["More"].tap()
        XCTAssertTrue(app.buttons["Pointer controls"].waitForExistence(timeout: 3), app.debugDescription)
        app.buttons["Pointer controls"].tap()
        let trackpad = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Trackpad mode'")).firstMatch
        XCTAssertTrue(trackpad.waitForExistence(timeout: 3), app.debugDescription)
        trackpad.tap()
        // The menu closes with an animation; tapping More before it finishes
        // dismisses the old menu instead of opening a new one (seen twice).
        XCTAssertTrue(app.buttons["Pointer controls"].waitForNonExistence(timeout: 2))
        let video = app.otherElements["remoteDisplay"]
        video.swipeRight()
        app.buttons["More"].tap()
        if !app.buttons["Pointer controls"].waitForExistence(timeout: 2) {
            app.buttons["More"].tap()
        }
        XCTAssertTrue(app.buttons["Pointer controls"].waitForExistence(timeout: 3), app.debugDescription)
        app.buttons["Pointer controls"].tap()
        let scroll = app.buttons["Scroll up"]
        XCTAssertTrue(scroll.waitForExistence(timeout: 3), app.debugDescription)
        scroll.tap()
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.7)
        video.pinch(withScale: 2, velocity: 1)
        XCTAssertTrue(app.buttons["Reset zoom"].waitForExistence(timeout: 3), app.debugDescription)
        app.buttons["Reset zoom"].tap()
        XCUIDevice.shared.orientation = .landscapeLeft
        app.buttons["More"].tap()
        app.buttons["Full screen"].tap()
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 5), app.debugDescription)
        XCTAssertGreaterThan(video.frame.width, video.frame.height, app.debugDescription)
        XCTAssertTrue(app.buttons["showControls"].isHittable)
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = "Paired full screen landscape"
        shot.lifetime = .keepAlways
        add(shot)
        app.buttons["showControls"].tap()
        app.buttons["Disconnect"].tap()
        XCUIDevice.shared.orientation = .portrait
        app.terminate()
        // A second launch loads the saved host and the device identity from
        // Keychain; no host offer is open any more.
        app.launchArguments = ["--diagnostics"]
        app.launch()
        XCTAssertTrue(app.buttons["connectButton"].waitForExistence(timeout: 5))
        app.buttons["connectButton"].tap()
        XCTAssertTrue(app.staticTexts["decodedFrames"].waitForExistence(timeout: 15), app.debugDescription)
        // The session and the trusted-device records both survive backgrounding.
        XCUIDevice.shared.press(.home)
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 5))
        app.activate()
        XCTAssertTrue(app.staticTexts["decodedFrames"].waitForExistence(timeout: 15), app.debugDescription)
        app.buttons["Disconnect"].tap()
    }

    /// A trusted session must keep decoding: no video stall, no reconnect,
    /// for longer than the engine's 10 s video watchdog.
    func testPairedSessionStaysLive() {
        continueAfterFailure = false
        let app = XCUIApplication()
        // The first paired test consumed the fixture's one pairing offer; the
        // app's stored device identity connects as a trusted device.
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "h264", "--diagnostics", "--udp", "--autoconnect"]
        app.launch()
        let frames = app.staticTexts["decodedFrames"]
        XCTAssertTrue(frames.waitForExistence(timeout: 20), app.debugDescription)
        expectation(for: NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'"), evaluatedWith: frames)
        waitForExpectations(timeout: 15)
        let first = frames.label
        // Twenty seconds is twice the video watchdog; the mock clip loops, so
        // the count must keep rising and the session must not reconnect.
        sleep(20)
        XCTAssertNotEqual(frames.label, first, "frames stopped arriving: \(frames.label)")
        XCTAssertTrue(app.staticTexts["sessionDetails"].label.contains("Reconnects 0"),
                      app.staticTexts["sessionDetails"].label)
        app.buttons["Disconnect"].tap()
    }

    /// Plan 13 SEC1: a host without device/long-code TLS is refused before a
    /// hello, with the one message every viewer shows.
    func testPlaintextHostIsRefused() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--legacy", "--host", "127.0.0.1", "--port", "15901",
                               "--codec", "h264", "--autoconnect"]
        app.launch()
        let message = app.staticTexts.containing(
            NSPredicate(format: "label CONTAINS 'old, insecure version'")
        ).firstMatch
        XCTAssertTrue(message.waitForExistence(timeout: 20), app.debugDescription)
        XCTAssertFalse(app.staticTexts["decodedFrames"].exists, "a plaintext host must never stream")
        XCTAssertTrue(app.buttons["connectButton"].waitForExistence(timeout: 5))
    }

    /// The paired host offers H.264 only, so asking for HEVC must step down
    /// inside the secure session rather than fail or downgrade the transport.
    func testPairedHostFallsBackFromHEVCToH264() {
        continueAfterFailure = false
        let app = XCUIApplication()
        // Same trusted identity as the paired test; no new offer exists.
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "hevc",
                               "--diagnostics", "--udp", "--autoconnect"]
        app.launch()
        let frames = app.staticTexts["decodedFrames"]
        XCTAssertTrue(frames.waitForExistence(timeout: 20), app.debugDescription)
        expectation(for: NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'"),
                    evaluatedWith: frames)
        waitForExpectations(timeout: 20)
        let stream = app.staticTexts.containing(
            NSPredicate(format: "label CONTAINS 'H.264'")
        ).firstMatch
        XCTAssertTrue(stream.exists, app.debugDescription)
        app.buttons["Disconnect"].tap()
    }
}
