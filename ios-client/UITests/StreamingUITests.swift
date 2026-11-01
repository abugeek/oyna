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
        let options = app.buttons["Connection options"]
        if !options.isHittable { app.swipeUp() }
        options.tap()
        let security = app.buttons.containing(NSPredicate(format: "label CONTAINS 'Connection security'")).firstMatch
        XCTAssertTrue(security.waitForExistence(timeout: 3), "no security row after tapping Connection options\n\(app.debugDescription)")
        // The paired transport is the default; the label spells it out.
        XCTAssertTrue(security.label.contains("Paired"), security.label)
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
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "h264", "--diagnostics", "--udp", "--accept-pairing", "--pair-device"]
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

    func testReconnectAfterDisconnect() { verifyReconnect(port: "15904") }
    func testReconnectAfterVideoStallsWithLiveControlConnection() { verifyReconnect(port: "15905") }

    private func verifyReconnect(port: String) {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--legacy", "--host", "127.0.0.1", "--port", port, "--codec", "h264", "--diagnostics", "--autoconnect"]
        app.launch()
        let details = app.staticTexts["sessionDetails"]
        XCTAssertTrue(details.waitForExistence(timeout: 20), app.debugDescription)
        expectation(for: NSPredicate(format: "label CONTAINS 'Reconnects 1'"), evaluatedWith: details)
        waitForExpectations(timeout: 30)
        let frames = app.staticTexts["decodedFrames"]
        expectation(for: NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'"), evaluatedWith: frames)
        waitForExpectations(timeout: 10)
        app.buttons["Disconnect"].tap()
    }

    func testVideoThenTouchAndKeyboard() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--legacy", "--no-reconnect", "--host", "127.0.0.1", "--port", "15901", "--codec", "h264", "--diagnostics", "--autoconnect"]
        app.launch()
        let frames = app.staticTexts["decodedFrames"]
        XCTAssertTrue(frames.waitForExistence(timeout: 30), app.debugDescription)
        let decoded = NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'")
        expectation(for: decoded, evaluatedWith: frames)
        waitForExpectations(timeout: 20)
        let video = app.otherElements["remoteDisplay"]
        XCTAssertTrue(video.exists)
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.4, dy: 0.5))
            .press(forDuration: 0.1, thenDragTo: video.coordinate(withNormalizedOffset: CGVector(dx: 0.6, dy: 0.5)))
        let screenshot = XCTAttachment(screenshot: app.screenshot())
        screenshot.name = "Mock host video after touch"
        screenshot.lifetime = .keepAlways
        add(screenshot)
        app.buttons["keyboardButton"].tap()
        let text = app.textFields["remoteText"]
        text.tap()
        text.typeText("hello")
        app.buttons["sendTextButton"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        app.buttons["remoteTab"].tap()
        app.buttons["remoteEscape"].tap()
        app.buttons["keyboardModifiers"].tap()
        let control = app.descendants(matching: .any)["controlModifier"].firstMatch
        XCTAssertTrue(control.exists, app.debugDescription)
        control.tap()
        text.tap()
        text.typeText("a")
        app.buttons["sendTextButton"].tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForNonExistence(timeout: 5))
        app.buttons["keyboardModifiers"].tap()
        app.descendants(matching: .any)["controlModifier"].firstMatch.tap()
        app.buttons["Disconnect"].tap()
        XCTAssertTrue(app.buttons["connectButton"].waitForExistence(timeout: 5))
    }

    func testHEVCVideo() {
        verifyVideo(port: "15902", codec: "hevc", expectedCodec: "HEVC")
    }

    func testUDPVideo() { verifyVideo(port: "15907", codec: "h264", expectedCodec: "H.264", udp: true) }

    func testCorruptVideoRecoversAtKeyframe() {
        let app = XCUIApplication()
        app.launchArguments = ["--legacy", "--no-reconnect", "--host", "127.0.0.1", "--port", "15909", "--codec", "h264", "--diagnostics", "--autoconnect"]
        app.launch()
        XCTAssertTrue(app.staticTexts["decodedFrames"].waitForExistence(timeout: 20), app.debugDescription)
        let dropped = app.staticTexts.containing(NSPredicate(format: "label CONTAINS 'Dropped 1'")).firstMatch
        XCTAssertTrue(dropped.waitForExistence(timeout: 15), app.debugDescription)
        let frames = app.staticTexts["decodedFrames"]
        expectation(for: NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'"), evaluatedWith: frames)
        waitForExpectations(timeout: 10)
        app.buttons["Disconnect"].tap()
    }

    func testHEVCRejectionFallsBackToH264() {
        verifyVideo(port: "15901", codec: "hevc", expectedCodec: "H.264")
    }

    private func verifyVideo(port: String, codec: String, expectedCodec: String, udp: Bool = false) {
        let app = XCUIApplication()
        app.launchArguments = ["--legacy", "--no-reconnect", "--host", "127.0.0.1", "--port", port, "--codec", codec, "--diagnostics", "--autoconnect"]
        if udp { app.launchArguments.append("--udp") }
        app.launch()
        let frames = app.staticTexts["decodedFrames"]
        XCTAssertTrue(frames.waitForExistence(timeout: 30), app.debugDescription)
        expectation(for: NSPredicate(format: "label != 'Decoded 0 frames' AND label != 'Decoded 1 frames'"), evaluatedWith: frames)
        waitForExpectations(timeout: 20)
        XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", expectedCodec)).firstMatch.exists)
        if udp { XCTAssertTrue(app.staticTexts.containing(NSPredicate(format: "label CONTAINS 'UDP / OYN2'")).firstMatch.waitForExistence(timeout: 5)) }
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "\(expectedCodec) playback"
        attachment.lifetime = .keepAlways
        add(attachment)
        app.buttons["Disconnect"].tap()
    }
}
