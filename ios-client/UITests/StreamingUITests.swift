import XCTest

@MainActor
final class StreamingUITests: XCTestCase {
    private func openMoreItem(_ app: XCUIApplication, _ title: String) {
        for _ in 0..<3 {
            if app.buttons["showControls"].exists {
                app.buttons["showControls"].tap()
                _ = app.buttons["More"].waitForExistence(timeout: 2)
            }
            if app.buttons["More"].exists {
                app.buttons["More"].tap()
            }
            if app.buttons[title].waitForExistence(timeout: 2) {
                app.buttons[title].tap()
                return
            }
        }
        XCTFail("Menu item \(title) not reachable: \(app.debugDescription)")
    }

    private func openSubmenuItem(_ app: XCUIApplication, _ menu: String, _ target: XCUIElement) {
        for _ in 0..<3 {
            if app.buttons["showControls"].exists {
                app.buttons["showControls"].tap()
                _ = app.buttons["More"].waitForExistence(timeout: 2)
            }
            if app.buttons["More"].exists {
                app.buttons["More"].tap()
            }
            if app.buttons[menu].waitForExistence(timeout: 2) {
                app.buttons[menu].tap()
            }
            if target.waitForExistence(timeout: 2) {
                target.tap()
                return
            }
        }
        XCTFail("Submenu item \(target) under \(menu) not reachable: \(app.debugDescription)")
    }

    private func endSession(_ app: XCUIApplication) {
        for _ in 0..<3 {
            if app.buttons["showControls"].exists {
                app.buttons["showControls"].tap()
                _ = app.buttons["endSession"].waitForExistence(timeout: 2)
            }
            if app.buttons["endSession"].exists {
                app.buttons["endSession"].tap()
                return
            }
            _ = app.buttons["showControls"].waitForExistence(timeout: 1)
        }
        XCTFail("endSession button not reachable: \(app.debugDescription)")
    }

    func testNearbyHostDiscovery() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--diagnostics"]
        app.launch()
        let host = app.buttons.matching(NSPredicate(format: "identifier == 'nearbyDevice'")).firstMatch
        for _ in 0..<5 where !host.waitForExistence(timeout: 2) { app.swipeUp() }
        XCTAssertTrue(host.waitForExistence(timeout: 10), app.debugDescription)
        let serviceName = host.label.components(separatedBy: ",").first ?? ""
        XCTAssertFalse(serviceName.isEmpty)
        XCTAssertFalse(app.buttons.containing(NSPredicate(format: "label CONTAINS 'Compatibility'")).firstMatch.exists)
        app.buttons["Open by address"].tap()
        let address = app.textFields["hostAddress"]
        XCTAssertTrue(address.waitForExistence(timeout: 3), app.debugDescription)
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
        openMoreItem(app, "Clipboard")
        app.buttons["fetchClipboard"].tap()
        let clipboard = app.staticTexts["hostClipboardText"]
        expectation(for: NSPredicate(format: "label == 'Oyna mock clipboard'"), evaluatedWith: clipboard)
        waitForExpectations(timeout: 5)
        app.buttons["Copy to this device"].tap()
        app.buttons["Paste text to host clipboard"].tap()
        app.buttons["Done"].tap()
        openSubmenuItem(app, "Display", app.buttons["Mock secondary"])
        let details = app.staticTexts["sessionDetails"]
        expectation(for: NSPredicate(format: "label BEGINSWITH 'Display 2'"), evaluatedWith: details)
        waitForExpectations(timeout: 10)
        let trackpad = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Trackpad mode'")).firstMatch
        openSubmenuItem(app, "Pointer controls", trackpad)
        // The menu closes with an animation; tapping More before it finishes
        // dismisses the old menu instead of opening a new one (seen twice).
        XCTAssertTrue(app.buttons["Pointer controls"].waitForNonExistence(timeout: 2))
        let video = app.otherElements["remoteDisplay"]
        video.swipeRight()
        openSubmenuItem(app, "Pointer controls", app.buttons["Scroll up"])
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.7)
        video.pinch(withScale: 2, velocity: 1)
        XCTAssertTrue(app.buttons["Reset zoom"].waitForExistence(timeout: 3), app.debugDescription)
        app.buttons["Reset zoom"].tap()
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertGreaterThan(video.frame.width, video.frame.height, app.debugDescription)
        XCTAssertTrue(app.buttons["showControls"].isHittable)
        let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        shot.name = "Paired full screen landscape"
        shot.lifetime = .keepAlways
        add(shot)
        endSession(app)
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
        endSession(app)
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
        endSession(app)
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
        endSession(app)
    }
}
