import XCTest

@MainActor
final class StreamingUITests: XCTestCase {
    private func captureScreen(_ name: String) {
        let image = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        image.name = name
        image.lifetime = .keepAlways
        add(image)
    }

    func testWelcomeToSettings() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--show-onboarding", "-AppleLanguages", "(en)"]
        app.launch()
        let next = app.buttons["onboardingContinueButton"]
        XCTAssertTrue(next.waitForExistence(timeout: 12))
        captureScreen("Welcome")
        next.tap()
        XCTAssertTrue(app.textFields["onboardingDeviceNameField"].waitForExistence(timeout: 5))
        captureScreen("Name")
        next.tap()
        let skip = app.buttons["onboardingSkipButton"]
        // The bundled tour includes connection types before permissions.
        // The fallback tour goes straight to permissions.
        for _ in 0..<2 {
            if skip.waitForExistence(timeout: 2) { break }
            captureScreen("Setup step")
            next.tap()
        }
        XCTAssertTrue(skip.waitForExistence(timeout: 5))
        captureScreen("Pair first")
        skip.tap()
        // iPad exposes the same tab as a nested pair of accessibility elements.
        let settings = app.buttons.matching(NSPredicate(format: "label == %@", "Settings")).firstMatch
        XCTAssertTrue(settings.waitForExistence(timeout: 5))
        captureScreen("Devices")
        openAdd(app, "openByAddress")
        let address = app.textFields["hostAddress"]
        XCTAssertTrue(address.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["addressConnectButton"].isEnabled)
        captureScreen("Address")
        address.tap()
        address.typeText("127.0.0.1")
        XCTAssertTrue(app.buttons["addressConnectButton"].isEnabled)
        closeAdd(app)
        let localDevice = app.buttons.matching(NSPredicate(format: "label IN %@", ["This iPad", "This iPhone"])).firstMatch
        XCTAssertTrue(localDevice.waitForExistence(timeout: 5))
        let deviceTitle = localDevice.label
        localDevice.tap()
        XCTAssertTrue(app.navigationBars[deviceTitle].waitForExistence(timeout: 5))
        captureScreen("This device")
        settings.tap()
        XCTAssertTrue(app.textFields["settingsDeviceNameField"].waitForExistence(timeout: 5))
        captureScreen("Settings")
        app.buttons["Gestures"].tap()
        XCTAssertTrue(app.navigationBars["Gestures"].waitForExistence(timeout: 5))
        captureScreen("Gestures")
    }

    /// Needs a paired device in the list, so it is for a real iPhone.
    func testSwipingACardShowsItsActions() throws {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["-AppleLanguages", "(en)"]
        app.launch()
        let card = app.buttons["connectButton"].firstMatch
        guard card.waitForExistence(timeout: 6) else { throw XCTSkip("No saved device") }
        card.swipeLeft()
        captureScreen("Swiped left")
        let remove = app.buttons["Remove"].firstMatch
        XCTAssertTrue(remove.waitForExistence(timeout: 3), app.debugDescription)
        XCTAssertTrue(app.buttons["Rename"].firstMatch.exists)
        remove.tap()
        // It asks first, and the card stays.
        let question = app.alerts.firstMatch
        XCTAssertTrue(question.waitForExistence(timeout: 3), app.debugDescription)
        captureScreen("Asks first")
        question.buttons["Cancel"].tap()
        XCTAssertTrue(card.waitForExistence(timeout: 3))
        card.swipeRight(velocity: .slow)
        captureScreen("Swiped right")
        // Out of reach it has nothing to send to.
        if card.label.contains("Ready") || app.staticTexts["Ready"].firstMatch.exists {
            XCTAssertTrue(app.buttons["Send files"].firstMatch.waitForExistence(timeout: 3), app.debugDescription)
        }
    }

    /// Only on a real, unlocked iPhone: the Simulator can't share its screen.
    /// Someone watching meanwhile sees whether the picture turns and keeps
    /// moving behind another app. `oyna-debug.log` says what iOS handed over.
    func testSharedScreenTurnsBehindAnotherApp() throws {
        #if targetEnvironment(simulator)
        throw XCTSkip("The Simulator has no screen to share")
        #else
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--diagnostics", "-AppleLanguages", "(en)"]
        app.launch()
        let share = app.switches["shareScreen"].firstMatch
        // The first tap can come while the page is still opening.
        for _ in 0..<4 where !share.exists {
            app.buttons["This iPhone"].firstMatch.tap()
            if share.waitForExistence(timeout: 1.5) { break }
        }
        XCTAssertTrue(share.exists, app.debugDescription)
        share.switches.firstMatch.tap()
        // Apple's window belongs to the system, not to Oyna.
        let system = XCUIApplication(bundleIdentifier: "com.apple.springboard")
        let button = system.buttons["Share Entire Screen"].firstMatch
        if !button.waitForExistence(timeout: 8) { captureScreen("No window") }
        XCTAssertTrue(button.exists, system.debugDescription + app.debugDescription)
        captureScreen("Apple's window")
        button.tap()
        XCTAssertTrue(app.staticTexts["Watching now"].waitForExistence(timeout: 10), system.debugDescription)

        func turn(_ place: String) {
            for way in [UIDeviceOrientation.landscapeLeft, .landscapeRight, .portrait] {
                XCUIDevice.shared.orientation = way
                Thread.sleep(forTimeInterval: 2)
                captureScreen("\(place) \(way.rawValue)")
            }
        }
        defer { XCUIDevice.shared.orientation = .portrait }
        turn("Oyna")
        app.staticTexts["Watching now"].tap()
        // Opened from the Mac if it can: XCTest waits a minute for Calculator to
        // be idle, and the phone locks meanwhile.
        let other = XCUIApplication(bundleIdentifier: "com.apple.calculator")
        if !other.wait(for: .runningForeground, timeout: 8) { other.activate() }
        turn("Calculator")
        app.activate()
        XCTAssertTrue(app.buttons["Stop"].waitForExistence(timeout: 5), "sharing ended behind the other app")
        app.buttons["Stop"].tap()
        #endif
    }

    private func openAdd(_ app: XCUIApplication, _ way: String) {
        let add = app.buttons["Add a device"].firstMatch
        XCTAssertTrue(add.waitForExistence(timeout: 5), app.debugDescription)
        add.tap()
        let row = app.buttons[way].firstMatch
        XCTAssertTrue(row.waitForExistence(timeout: 5), app.debugDescription)
        captureScreen("Add a device")
        row.tap()
    }

    private func closeAdd(_ app: XCUIApplication) {
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["Done"].tap()
        XCTAssertTrue(app.buttons["Done"].waitForNonExistence(timeout: 5))
    }

    private func visitOnce(_ app: XCUIApplication, port: String) {
        openAdd(app, "helpOnce")
        let address = app.textFields["hostAddress"]
        XCTAssertTrue(address.waitForExistence(timeout: 5))
        address.tap()
        address.typeText("127.0.0.1")
        let field = app.textFields["hostPort"]
        // At its right edge, so the cursor lands after the number.
        field.coordinate(withNormalizedOffset: CGVector(dx: 0.99, dy: 0.5)).tap()
        field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: 5) + port)
        captureScreen("Help someone once")
        app.buttons["visitOnceButton"].tap()
    }

    /// "Help someone once": let in, it opens and leaves nothing behind; refused,
    /// it says so and does not ask again. Then "Forget everything" erases all.
    func testHelpOnceThenForgetEverything() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launchArguments = ["--skip-onboarding", "-AppleLanguages", "(en)"]
        app.launch()
        visitOnce(app, port: "15911")
        XCTAssertTrue(app.buttons["endSession"].waitForExistence(timeout: 20), app.debugDescription)
        captureScreen("One-time visit")
        openMoreItem(app, "Gestures")
        app.buttons["Done"].tap()
        endSession(app)
        XCTAssertFalse(app.buttons["connectButton"].waitForExistence(timeout: 3), "a one-time visit must not be saved")
        visitOnce(app, port: "15912")
        XCTAssertTrue(app.staticTexts["They didn't allow it."].waitForExistence(timeout: 20), app.debugDescription)
        captureScreen("Refused visit")
        app.buttons["OK"].tap()

        app.buttons.matching(NSPredicate(format: "label == 'Settings'")).firstMatch.tap()
        let stored = app.buttons["What Oyna stores"]
        for _ in 0..<4 where !(stored.exists && stored.isHittable) { app.swipeUp() }
        stored.tap()
        XCTAssertTrue(app.staticTexts["This device's name and keys"].waitForExistence(timeout: 5), app.debugDescription)
        captureScreen("What Oyna stores")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["forgetEverything"].waitForExistence(timeout: 5))
        app.buttons["forgetEverything"].tap()
        captureScreen("Forget everything")
        app.alerts.buttons["Forget everything"].tap()
        // Erasing asks for the device's passcode. The simulator takes any.
        let passcode = XCUIApplication(bundleIdentifier: "com.apple.springboard").secureTextFields.firstMatch
        if passcode.waitForExistence(timeout: 5) { passcode.typeText("1234\n") }
        XCTAssertTrue(app.descendants(matching: .any)["everythingForgotten"].waitForExistence(timeout: 10), app.debugDescription)
        app.terminate()
        app.launchArguments = ["-AppleLanguages", "(en)"]
        app.launch()
        XCTAssertTrue(app.buttons["onboardingContinueButton"].waitForExistence(timeout: 12), "it must start from the beginning")
    }

    private func openMoreItem(_ app: XCUIApplication, _ title: String) {
        for _ in 0..<3 {
            if app.buttons["showControls"].exists {
                app.buttons["showControls"].tap()
                _ = app.buttons["More"].waitForExistence(timeout: 2)
            }
            if app.buttons["More"].exists {
                app.buttons["More"].tap()
            }
            if app.buttons[title].waitForExistence(timeout: 5) {
                XCTAssertTrue(app.buttons[title].wait(for: \.isHittable, toEqual: true, timeout: 5))
                if title == "Gestures" { captureScreen("More") }
                app.buttons[title].tap()
                return
            }
        }
        XCTFail("Menu item \(title) not reachable: \(app.debugDescription)")
    }

    private func chooseControl(_ app: XCUIApplication, _ title: String, _ target: XCUIElement) {
        openMoreItem(app, title)
        XCTAssertTrue(target.waitForExistence(timeout: 8))
        XCTAssertTrue(target.wait(for: \.isHittable, toEqual: true, timeout: 5))
        captureScreen(title)
        target.tap()
        XCTAssertTrue(app.navigationBars[title].waitForNonExistence(timeout: 5))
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
        openAdd(app, "openByAddress")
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
        openMoreItem(app, "Gestures")
        XCTAssertTrue(app.navigationBars["Gestures"].waitForExistence(timeout: 5))
        captureScreen("Gestures")
        app.buttons["Done"].tap()
        XCTAssertTrue(app.navigationBars["Gestures"].waitForNonExistence(timeout: 5))
        openMoreItem(app, "Clipboard")
        XCTAssertTrue(app.buttons["fetchClipboard"].waitForExistence(timeout: 5))
        app.buttons["fetchClipboard"].tap()
        let clipboard = app.staticTexts["hostClipboardText"]
        expectation(for: NSPredicate(format: "label == 'Oyna mock clipboard'"), evaluatedWith: clipboard)
        waitForExpectations(timeout: 5)
        captureScreen("Clipboard")
        app.buttons["Copy to this device"].tap()
        // By identifier: the technical details behind the sheet carry the same words.
        XCTAssertTrue(app.staticTexts["clipboardMessage"].waitForExistence(timeout: 5), app.debugDescription)
        captureScreen("Clipboard copied")
        app.buttons["Paste text to host clipboard"].tap()
        app.buttons["Done"].tap()
        chooseControl(app, "Display", app.buttons["Mock secondary"])
        let details = app.staticTexts["sessionDetails"]
        expectation(for: NSPredicate(format: "label BEGINSWITH 'Display 2'"), evaluatedWith: details)
        waitForExpectations(timeout: 10)
        let trackpad = app.descendants(matching: .any).matching(NSPredicate(format: "label == 'Trackpad mode'")).firstMatch
        chooseControl(app, "Touch mode", trackpad)
        let video = app.otherElements["remoteDisplay"]
        video.swipeRight()
        chooseControl(app, "Touch mode", app.buttons["Scroll up"])
        XCTAssertTrue(app.buttons["Scroll up"].waitForNonExistence(timeout: 5))
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).press(forDuration: 0.7)
        video.pinch(withScale: 2, velocity: 1)
        XCTAssertTrue(app.buttons["Reset zoom"].waitForExistence(timeout: 3), app.debugDescription)
        app.buttons["Reset zoom"].tap()
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertGreaterThan(video.frame.width, video.frame.height, app.debugDescription)
        XCTAssertTrue(app.buttons["showControls"].isHittable)
        XCTAssertTrue(details.label.contains("Reconnects 0"), details.label)
        captureScreen("Paired full screen landscape")
        endSession(app)
        XCTAssertTrue(app.buttons["connectButton"].waitForExistence(timeout: 8))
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
        XCTAssertTrue(app.wait(for: .runningBackground, timeout: 5), "state \(app.state.rawValue)")
        app.activate()
        XCTAssertTrue(app.staticTexts["decodedFrames"].waitForExistence(timeout: 15), app.debugDescription)
        endSession(app)
    }

    /// Upright, the picture docks above a trackpad and the bar stays; direct
    /// touch and landscape give the whole screen back to the picture.
    func testPortraitTrackpadDock() {
        continueAfterFailure = false
        let app = XCUIApplication()
        XCUIDevice.shared.orientation = .portrait
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "h264", "--udp", "--accept-pairing", "--pair-device", "-AppleLanguages", "(en)"]
        app.launch()
        let escape = app.buttons["remoteEscape"]
        XCTAssertTrue(escape.waitForExistence(timeout: 30), app.debugDescription)
        XCTAssertFalse(app.buttons["showControls"].exists)
        let video = app.otherElements["remoteDisplay"]
        video.coordinate(withNormalizedOffset: CGVector(dx: 0.3, dy: 0.7))
            .press(forDuration: 0.05, thenDragTo: video.coordinate(withNormalizedOffset: CGVector(dx: 0.7, dy: 0.75)))
        sleep(4)
        XCTAssertTrue(app.buttons["endSession"].isHittable, "the bar must stay while docked")
        captureScreen("Docked")
        app.buttons["keyboardButton"].tap()
        let text = app.textFields["remoteText"]
        XCTAssertTrue(text.waitForExistence(timeout: 5))
        text.tap()
        XCTAssertTrue(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons["pointerModeButton"].label, "Trackpad", "typing must not change the touch mode")
        captureScreen("Docked typing")
        app.buttons["keyboardButton"].tap()
        XCTAssertTrue(text.waitForNonExistence(timeout: 5))
        app.buttons["pointerModeButton"].tap()
        XCTAssertTrue(escape.waitForNonExistence(timeout: 5))
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 10))
        captureScreen("Direct touch")
        app.buttons["showControls"].tap()
        XCTAssertTrue(app.buttons["pointerModeButton"].waitForExistence(timeout: 5))
        app.buttons["pointerModeButton"].tap()
        XCTAssertTrue(escape.waitForExistence(timeout: 5))
        XCUIDevice.shared.orientation = .landscapeLeft
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 10), app.debugDescription)
        app.buttons["showControls"].tap()
        captureScreen("Landscape")
        endSession(app)
        XCUIDevice.shared.orientation = .portrait
    }

    /// A whole iPad held upright starts with direct touch; picking the trackpad
    /// docks the picture, and typing must not undock it.
    func testPadPortraitTrackpad() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad, "iPad only")
        continueAfterFailure = false
        let app = XCUIApplication()
        XCUIDevice.shared.orientation = .portrait
        app.launchArguments = ["--host", "127.0.0.1", "--port", "15908", "--codec", "h264", "--udp", "--accept-pairing", "--pair-device", "-AppleLanguages", "(en)"]
        app.launch()
        XCTAssertTrue(app.buttons["showControls"].waitForExistence(timeout: 40), app.debugDescription)
        app.buttons["showControls"].tap()
        let mode = app.buttons["pointerModeButton"]
        XCTAssertTrue(mode.waitForExistence(timeout: 5))
        XCTAssertEqual(mode.label, "Direct touch")
        mode.tap()
        let escape = app.buttons["remoteEscape"]
        XCTAssertTrue(escape.waitForExistence(timeout: 5))
        captureScreen("Pad docked")
        app.buttons["keyboardButton"].tap()
        XCTAssertTrue(app.textFields["remoteText"].waitForExistence(timeout: 5))
        app.textFields["remoteText"].tap()
        sleep(4)
        XCTAssertTrue(app.buttons["endSession"].isHittable, "typing must not undock the picture")
        XCTAssertFalse(app.buttons["showControls"].exists)
        captureScreen("Pad docked typing")
        app.buttons["keyboardButton"].tap()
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
