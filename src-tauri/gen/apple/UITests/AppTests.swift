import XCTest

/// The app in the simulator against a development hub with test data (scripts/ios-simulator.sh ui-test,
/// Spanwire/spanwire#465): sign in through the system's sheet with the mailed code, see the sessions, open one, answer
/// its permission question, send a message, swipe the side bar open, sign out. A screenshot after each step goes to
/// SPANWIRE_SCREENSHOTS.
///
/// The hub's test data is a station "Studio Mac" of phone@example.com with three sessions, one of them asking to run
/// `npm test`, which answers a prompt with "You said: …" (the handover on Spanwire/spanwire#465 says how to start it).
@MainActor
final class AppTests: XCTestCase {
    let env = ProcessInfo.processInfo.environment
    let email = "phone@example.com"

    override func setUp() {
        continueAfterFailure = false
    }

    func shot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        if let dir = env["SPANWIRE_SCREENSHOTS"] {
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
    }

    var mailpit: URL { URL(string: env["SPANWIRE_MAILPIT_URL"] ?? "http://localhost:8325")! }

    /// The code in the newest sign-in mail to `to`, from Mailpit's API.
    func mailedCode(to: String) throws -> String {
        for _ in 0..<50 {
            var search = URLComponents(url: mailpit.appendingPathComponent("api/v1/search"), resolvingAgainstBaseURL: false)!
            search.queryItems = [URLQueryItem(name: "query", value: "to:\(to)")]
            if let data = try? Data(contentsOf: search.url!),
               let list = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               let id = (list["messages"] as? [[String: Any]])?.first?["ID"] as? String,
               let msg = try? Data(contentsOf: mailpit.appendingPathComponent("api/v1/message/\(id)")),
               let text = (try? JSONSerialization.jsonObject(with: msg) as? [String: Any])?["Text"] as? String,
               let range = text.range(of: #"\b\d{6}\b"#, options: .regularExpression) {
                return String(text[range])
            }
            usleep(200_000)
        }
        XCTFail("no sign-in mail for \(to) reached \(mailpit)")
        return ""
    }

    /// Mailpit emptied, so the next code read is the one just sent.
    func deleteMail() {
        var req = URLRequest(url: mailpit.appendingPathComponent("api/v1/messages"))
        req.httpMethod = "DELETE"
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: req) { _, _, _ in done.signal() }.resume()
        done.wait()
    }

    func labelled(_ app: XCUIApplication, containing text: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    /// What the open session shows, each line counted: the conversation so far, to be the same after a reconnect.
    let conversation = [
        "Fix the flaky upload test",
        "The upload test races the progress event",
        "Tests passed.",
        "Thanks, please open the pull request",
        "You said: Thanks, please open the pull request",
    ]

    func counts(_ app: XCUIApplication) -> [Int] {
        conversation.map { app.staticTexts.matching(NSPredicate(format: "label CONTAINS %@", $0)).count }
    }

    /// Whether the hub answers at all: through the web image, a stopped hub is a 502 or no answer.
    func hubAnswers() -> Bool {
        let hub = URL(string: env["SPANWIRE_HUB_URL"] ?? "http://localhost:3300")!.appendingPathComponent("api/v1/me")
        var status = 0
        let done = DispatchSemaphore(value: 0)
        var req = URLRequest(url: hub)
        req.timeoutInterval = 3
        URLSession.shared.dataTask(with: req) { _, res, _ in
            status = (res as? HTTPURLResponse)?.statusCode ?? 0
            done.signal()
        }.resume()
        done.wait()
        return status > 0 && status < 500
    }

    /// SPANWIRE_RECONNECT: a minute in the background, then a stop and start of the hub (scripts/ios-simulator.sh
    /// restarts it while the test waits); each time the conversation comes back complete, nothing in it twice, and a
    /// message after the restart is answered.
    func reconnects(_ app: XCUIApplication) throws {
        let before = counts(app)
        XCTAssertFalse(before.contains(0), "the conversation before the reconnects is incomplete: \(before)")

        XCUIDevice.shared.press(.home)
        sleep(60)
        app.activate()
        sleep(5)
        XCTAssertTrue(labelled(app, containing: "You said: Thanks, please open the pull request").waitForExistence(timeout: 30))
        XCTAssertEqual(counts(app), before, "after a minute in the background")
        shot("12-back-from-the-background")

        var down = false
        for _ in 0..<180 where !down {
            down = !hubAnswers()
            sleep(1)
        }
        XCTAssertTrue(down, "the hub never stopped")
        var up = false
        for _ in 0..<180 where !up {
            up = hubAnswers()
            sleep(1)
        }
        XCTAssertTrue(up, "the hub never came back")
        sleep(15)
        XCTAssertEqual(counts(app), before, "after the hub's restart")
        shot("13-after-the-hub-restarted")

        let prompt = app.textViews["Prompt"]
        prompt.tap()
        prompt.typeText("And after the restart?")
        app.buttons["Send"].tap()
        XCTAssertTrue(labelled(app, containing: "You said: And after the restart?").waitForExistence(timeout: 60))
        if app.buttons["Done"].exists { app.buttons["Done"].tap() }
        sleep(2)
        XCTAssertEqual(counts(app), before, "after a message after the restart")
        shot("14-answered-after-the-restart")
    }

    /// A swipe from the left edge: the side bar, the way to the other pages on a phone.
    func openSideBar(_ app: XCUIApplication) {
        let edge = app.coordinate(withNormalizedOffset: CGVector(dx: 0.0, dy: 0.5))
        edge.press(forDuration: 0.05, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.8, dy: 0.5)))
        XCTAssertTrue(app.buttons["Close the side bar"].waitForExistence(timeout: 10))
    }

    /// SPANWIRE_PAGES: the composer's image button, Tasks and Workspaces.
    func otherPages(_ app: XCUIApplication) {
        // The composer's + opens mode and model; images have a button of their own, for an agent that takes them.
        app.descendants(matching: .any)["Mode and model"].firstMatch.tap()
        sleep(1)
        shot("15-composer-menu")
        app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.2)).tap()
        sleep(1)
        let image = labelled(app, containing: "Add images")
        if !image.waitForExistence(timeout: 10), let dir = env["SPANWIRE_SCREENSHOTS"] {
            try? app.debugDescription.write(toFile: dir + "/tree.txt", atomically: true, encoding: .utf8)
        }
        XCTAssertTrue(image.exists, "no image button in the composer")
        image.tap()
        sleep(2)
        shot("15-image-picker")
        for cancel in [app.buttons["Cancel"], XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Cancel"]] where cancel.exists {
            cancel.tap()
        }
        if app.buttons["Close"].exists { app.buttons["Close"].tap() }
        sleep(1)
        for (page, name) in [("Tasks", "16-tasks"), ("Workspaces", "17-workspaces")] {
            openSideBar(app)
            app.links[page].firstMatch.tap()
            sleep(3)
            shot(name)
        }
    }

    /// The springboard's banner of the notification `xcrun simctl push` sent (scripts/ios-simulator.sh, SPANWIRE_PUSH).
    func banner() -> XCUIElement {
        XCUIApplication(bundleIdentifier: "com.apple.springboard").descendants(matching: .any)
            .matching(NSPredicate(format: "label CONTAINS 'A session needs you'")).firstMatch
    }

    /// SPANWIRE_PUSH: notifications through Apple were turned on before (the app's memory, written by the script), so the next
    /// start asks to allow them and sends the token again (which fails in the simulator, without the entitlement).
    /// Then a notification while the app is open, tapped: the app opens its path, /tasks. Then the app closed, a
    /// notification tapped: it starts the app at its path, /workspaces.
    func notifications(_ app: XCUIApplication) throws {
        // The script writes the app's memory into its data folder, which only the Mac can find.
        shot("18-before-a-start-with-push-on")
        let written = URL(fileURLWithPath: env["SPANWIRE_SCREENSHOTS"]!).appendingPathComponent("push-on")
        for _ in 0..<30 where !FileManager.default.fileExists(atPath: written.path) { sleep(1) }
        XCTAssertTrue(FileManager.default.fileExists(atPath: written.path), "the script didn't turn push on")
        app.terminate()
        app.launch()
        // iOS asks once; a simulator that was asked before keeps the answer.
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow"]
        if allow.waitForExistence(timeout: 10) {
            shot("19-asked-to-allow")
            allow.tap()
        }
        XCTAssertTrue(app.buttons["Open the side bar"].waitForExistence(timeout: 30))
        sleep(2)

        shot("20-before-the-first-notification") // the script sends one now, to /tasks
        XCTAssertTrue(banner().waitForExistence(timeout: 30), "no notification while the app is open")
        shot("21-notification-while-open")
        banner().tap()
        sleep(3)
        shot("22-tapped-opens-tasks")

        app.terminate()
        sleep(2)
        shot("23-app-closed") // the script sends one now, to /workspaces
        XCTAssertTrue(banner().waitForExistence(timeout: 30), "no notification with the app closed")
        banner().tap()
        XCTAssertTrue(app.wait(for: .runningForeground, timeout: 30))
        sleep(6)
        shot("24-tap-started-the-app-at-workspaces")
    }

    func testSignInAnswerAndSignOut() throws {
        let app = XCUIApplication()
        app.launchEnvironment["SPANWIRE_HUB_URL"] = env["SPANWIRE_HUB_URL"] ?? "http://localhost:3300"
        app.launch()

        // Signed out: the app's own page asks to sign in.
        let signIn = app.webViews.buttons["Sign in"]
        XCTAssertTrue(signIn.waitForExistence(timeout: 30))
        shot("01-signed-out")

        // The system's sign-in sheet with the hub's sign-in page: the address, then the mailed code, then the consent.
        signIn.tap()
        let address = app.textFields["Email"]
        XCTAssertTrue(address.waitForExistence(timeout: 30))
        deleteMail()
        address.tap()
        address.typeText(email)
        shot("02-sheet-address")
        address.typeText("\n")
        let code = app.textFields["Code"]
        XCTAssertTrue(code.waitForExistence(timeout: 30))
        code.tap()
        code.typeText(try mailedCode(to: email) + "\n")
        let allow = app.buttons["Allow"]
        XCTAssertTrue(allow.waitForExistence(timeout: 30))
        shot("03-sheet-consent")
        allow.tap()

        // Back in the app, signed in: the side bar lists the station's sessions.
        let openBar = app.buttons["Open the side bar"]
        XCTAssertTrue(openBar.waitForExistence(timeout: 30))
        openBar.tap()
        let waiting = labelled(app, containing: "Fix the flaky upload test")
        XCTAssertTrue(waiting.waitForExistence(timeout: 30))
        XCTAssertTrue(labelled(app, containing: "Renew the certificates").exists)
        sleep(1)
        shot("04-sessions")

        // The session that waits: its conversation and the permission question.
        app.links.matching(NSPredicate(format: "label BEGINSWITH 'Fix the flaky upload test'")).firstMatch.tap()
        let yes = app.buttons["Yes"]
        XCTAssertTrue(yes.waitForExistence(timeout: 30))
        shot("05-session-asks")
        yes.tap()
        XCTAssertTrue(app.staticTexts["Tests passed."].waitForExistence(timeout: 30))
        shot("06-permission-answered")

        // A message, typed with the keyboard over the lower half of the screen.
        let prompt = app.textViews["Prompt"]
        prompt.tap()
        prompt.typeText("Thanks, please open the pull request")
        sleep(1)
        shot("07-typing")
        app.buttons["Send"].tap()
        XCTAssertTrue(labelled(app, containing: "You said: Thanks, please open the pull request").waitForExistence(timeout: 30))
        if app.buttons["Done"].exists { app.buttons["Done"].tap() }
        sleep(1)
        shot("08-message-sent")

        if env["SPANWIRE_PAGES", default: ""] != "" { otherPages(app) }
        if env["SPANWIRE_PUSH", default: ""] != "" { try notifications(app) }
        if env["SPANWIRE_RECONNECT", default: ""] != "" { try reconnects(app) }
        if env["SPANWIRE_STAY_SIGNED_IN", default: ""] != "" { return }

        // A swipe from the left edge opens the side bar, the way back to the conversations on a phone.
        openSideBar(app)
        sleep(6) // until the "Sent." notice over the account menu has gone
        shot("09-swiped-to-side-bar")

        // Sign out from the account menu: the app forgets its tokens and asks to sign in again.
        app.descendants(matching: .any)["Account menu for phone"].firstMatch.tap()
        XCTAssertTrue(app.buttons["Sign out"].waitForExistence(timeout: 10))
        shot("10-account-menu")
        // WebKit reports the last item's frame from its top to far below the menu, so XCTest finds no point to tap in
        // it: tapped just below its top edge instead (an item is 37 points tall).
        app.buttons["Sign out"].coordinate(withNormalizedOffset: .zero).withOffset(CGVector(dx: 60, dy: 18)).tap()
        XCTAssertTrue(app.webViews.buttons["Sign in"].waitForExistence(timeout: 30))
        shot("11-signed-out-again")
    }
}
