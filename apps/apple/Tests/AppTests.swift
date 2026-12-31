import XCTest

/// Uses the app as a person would, on the server in BEAMSPEAK_TEST_SERVER.
/// Someone who answers to nothing but is in voice should be in its lobby.
final class AppTests: XCTestCase {
    @MainActor private var app: XCUIApplication { XCUIApplication() }

    override func setUp() { continueAfterFailure = false }

    @MainActor func testWritingAndVoice() throws {
        guard let server = ProcessInfo.processInfo.environment["BEAMSPEAK_TEST_SERVER"] else {
            throw XCTSkip("There is no server to test with")
        }
        app.launch()
        keep("welcome")
        fill("Your name (optional)", "Ada")
        fill("Server address or invite link", server)
        app.buttons["Connect"].firstMatch.tap()

        // Nobody enters a channel without choosing one.
        XCTAssert(text(containing: "Choose a channel").waitForExistence(timeout: 20))
        keep("home")
        tower()
        openPlaces()
        let lobby = app.buttons["lobby"].firstMatch
        XCTAssert(lobby.waitForExistence(timeout: 10))
        XCTAssert(app.textFields["Open a channel"].firstMatch.waitForExistence(timeout: 5))
        let create = app.buttons["Create channel"].firstMatch
        if create.exists && create.isHittable {
            create.tap()
            let restricted = app.switches["Invite only"].firstMatch
            XCTAssert(restricted.waitForExistence(timeout: 5))
            XCTAssertEqual(restricted.value as? String, "1")
            app.buttons["Close"].firstMatch.tap()
        }
        keep("places")
        lobby.tap()

        let message = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == 'Message #lobby' OR placeholderValue == 'Message #lobby'")).firstMatch
        XCTAssert(message.waitForExistence(timeout: 20))
        app.terminate()
        app.launch()
        XCTAssert(message.waitForExistence(timeout: 20))
        XCTAssert(app.buttons["Join voice"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["Leave voice"].exists)
        keep("lobby")
        message.tap()
        message.typeText("hello from a phone")
        app.buttons["Send"].tap()
        XCTAssert(text(containing: "hello from a phone").waitForExistence(timeout: 10))
        keep("message")

        message.tap()
        XCTAssert(app.keyboards.firstMatch.waitForExistence(timeout: 5))
        message.typeText("one more with the keyboard up")
        app.buttons["Send"].tap()
        let last = text(containing: "one more with the keyboard up")
        XCTAssert(last.waitForExistence(timeout: 6))
        XCTAssert(last.isHittable)

        files()
        app.buttons["Join voice"].tap()
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Don’t Allow"].firstMatch
        // The microphone and then notifications.
        for _ in 0..<2 where allow.waitForExistence(timeout: 4) {
            allow.tap()
            sleep(1)
        }
        XCTAssert(app.buttons["Leave voice"].waitForExistence(timeout: 20))
        people()
        XCTAssert(text(containing: "Ada").waitForExistence(timeout: 5))
        XCTAssert(app.buttons["Close channel"].exists)
        keep("people")
        app.swipeDown(velocity: .fast)
        app.swipeDown(velocity: .fast)
        let joining = app.staticTexts["Joining lobby"]
        let linked = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: joining)
        XCTAssertEqual(XCTWaiter.wait(for: [linked], timeout: 15), .completed)
        keep("voice")
        XCTAssert(text(containing: "hello from a phone").isHittable)
        // With the keyboard up there is less room.
        message.tap()
        sleep(1)
        keep("typing")
        XCTAssert(text(containing: "hello from a phone").isHittable)
        shares()
        app.buttons["Leave voice"].tap()
        XCTAssert(app.buttons["Join voice"].waitForExistence(timeout: 10))

        let greeting = text(containing: "good evening")
        greeting.press(forDuration: 1.2)
        XCTAssert(app.buttons["Copy text"].waitForExistence(timeout: 5))
        keep("options")
        app.buttons["Report"].tap()
        XCTAssert(app.alerts.textFields.firstMatch.waitForExistence(timeout: 5))
        keep("report")
        app.alerts.buttons["Cancel"].tap()
        greeting.press(forDuration: 1.2)
        app.buttons["Block"].firstMatch.tap()
        XCTAssert(app.alerts.buttons["Block"].waitForExistence(timeout: 5))
        app.alerts.buttons["Block"].tap()
        XCTAssert(greeting.waitForNonExistence(timeout: 10))

        people()
        app.buttons["Close channel"].tap()
        let unblock = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Unblock '")).firstMatch
        XCTAssert(unblock.waitForExistence(timeout: 5))
        keep("blocked")
        unblock.tap()
        XCTAssert(unblock.waitForNonExistence(timeout: 10))
        openPlaces()
        app.buttons["Leave this server"].firstMatch.tap()
        XCTAssert(app.buttons["Connect"].firstMatch.waitForExistence(timeout: 10))
        app.terminate()
        app.launch()
        XCTAssert(app.buttons["Connect"].firstMatch.waitForExistence(timeout: 10))
    }

    @MainActor private func tower() {
        let visit = app.buttons["Visit in 3D"].firstMatch
        XCTAssert(visit.waitForExistence(timeout: 15))
        visit.tap()
        XCTAssert(app.alerts.buttons["Enter tower"].waitForExistence(timeout: 5))
        app.alerts.buttons["Enter tower"].tap()
        XCTAssert(app.buttons["Zoom in"].waitForExistence(timeout: 15))
        XCTAssert(text(containing: "You").waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["Leave voice"].exists)
        app.buttons["Zoom in"].tap()
        app.buttons["Zoom out"].tap()
        keep("tower")
        app.buttons["Panels"].tap()
        let lobby = app.buttons["lobby"].firstMatch
        XCTAssert(lobby.waitForExistence(timeout: 10))
        lobby.tap()
        let message = app.descendants(matching: .any)
            .matching(NSPredicate(format: "label == 'Message #lobby' OR placeholderValue == 'Message #lobby'")).firstMatch
        XCTAssert(message.waitForExistence(timeout: 10))
        XCTAssert(app.buttons["Back to tower"].exists)
        keep("tower-panel")
        app.buttons["Back to tower"].tap()
        XCTAssert(app.buttons["Exit 3D"].waitForExistence(timeout: 10))
        app.buttons["Exit 3D"].tap()
        XCTAssert(text(containing: "Choose a channel").waitForExistence(timeout: 10))
    }

    /// Sends one of the pictures that every simulator has.
    @MainActor private func files() {
        app.buttons["Add files"].tap()
        XCTAssert(app.buttons["Photos and videos"].waitForExistence(timeout: 5))
        keep("attach")
        app.buttons["Photos and videos"].tap()
        let photo = app.images.matching(NSPredicate(format: "label BEGINSWITH 'Photo, '")).firstMatch
        XCTAssert(photo.waitForExistence(timeout: 30))
        photo.tap()
        app.buttons["Add"].firstMatch.tap()
        let remove = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Remove '")).firstMatch
        XCTAssert(remove.waitForExistence(timeout: 10))
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == true"), object: app.buttons["Send"])
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 20), .completed)
        keep("attached")
        app.buttons["Send"].tap()
        let picture = app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'Open '")).firstMatch
        XCTAssert(picture.waitForExistence(timeout: 20))
        sleep(2)
        keep("picture")
        picture.tap()
        XCTAssert(app.buttons["Close"].waitForExistence(timeout: 10))
        sleep(2)
        keep("viewer")
        app.buttons["Save"].firstMatch.tap()
        sleep(3)
        keep("save")
        app.swipeDown(velocity: .fast)
        app.swipeDown(velocity: .fast)
        app.buttons["Close"].firstMatch.tap()
        XCTAssert(app.buttons["Join voice"].waitForExistence(timeout: 5))
    }

    /// Watches what the one in voice shares.
    @MainActor private func shares() {
        XCTAssert(text(containing: "shares a window").waitForExistence(timeout: 20))
        app.buttons["Share your screen or camera"].tap()
        XCTAssert(app.buttons["Share your camera"].waitForExistence(timeout: 5))
        keep("share")
        // Anywhere else closes the menu.
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.35)).tap()
        app.buttons["Watch"].tap()
        XCTAssert(app.buttons["Fill the screen"].waitForExistence(timeout: 10))
        XCTAssert(app.staticTexts["Waiting for the picture"].waitForNonExistence(timeout: 20))
        sleep(2)
        keep("watching")
        app.buttons["Fill the screen"].firstMatch.tap()
        XCTAssert(app.buttons["Back"].waitForExistence(timeout: 5))
        sleep(2)
        keep("filled")
        app.buttons["Back"].tap()
        app.buttons["Stop watching"].tap()
        XCTAssert(app.buttons["Watch"].waitForExistence(timeout: 10))
    }

    @MainActor private func people() {
        app.buttons.matching(NSPredicate(format: "label BEGINSWITH 'People:'")).firstMatch.tap()
        sleep(1)
    }

    /// On small screens, the list is behind the page.
    @MainActor private func openPlaces() {
        if !app.buttons["lobby"].firstMatch.waitForExistence(timeout: 2) {
            app.navigationBars.buttons.firstMatch.tap()
        }
    }

    @MainActor private func fill(_ label: String, _ text: String) {
        let field = app.textFields[label]
        XCTAssert(field.waitForExistence(timeout: 10))
        field.tap()
        if let old = field.value as? String, old != label, !old.isEmpty {
            field.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: old.count))
        }
        field.typeText(text)
    }

    @MainActor private func text(containing part: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", part)).firstMatch
    }

    @MainActor private func keep(_ name: String) {
        let picture = XCTAttachment(screenshot: app.screenshot())
        picture.name = name
        picture.lifetime = .keepAlways
        add(picture)
    }
}
