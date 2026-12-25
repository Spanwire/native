import XCTest

@MainActor
final class AppTests: XCTestCase {
    let env = ProcessInfo.processInfo.environment

    func note(_ s: String) {
        if let dir = env["SPANWIRE_SCREENSHOTS"] {
            let url = URL(fileURLWithPath: dir).appendingPathComponent("notes.txt")
            let line = "\(s)\n"
            if let h = try? FileHandle(forWritingTo: url) { h.seekToEndOfFile(); h.write(line.data(using: .utf8)!); h.closeFile() }
            else { try? line.write(to: url, atomically: true, encoding: .utf8) }
        }
    }

    func shot(_ name: String) {
        let png = XCUIScreen.main.screenshot().pngRepresentation
        if let dir = env["SPANWIRE_SCREENSHOTS"] {
            try? png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("\(name).png"))
        }
    }

    func dump(_ app: XCUIApplication, _ tag: String) {
        note("\(tag) fields: \(app.textFields.allElementsBoundByIndex.map { $0.label }) views: \(app.textViews.allElementsBoundByIndex.map { $0.label })")
        note("\(tag) buttons: \(app.buttons.allElementsBoundByIndex.map { $0.label })")
        note("\(tag) links: \(app.links.allElementsBoundByIndex.map { $0.label })")
        note("\(tag) texts: \(app.staticTexts.allElementsBoundByIndex.map { $0.label })")
    }

    var mailpit: URL { URL(string: env["SPANWIRE_MAILPIT_URL"] ?? "http://localhost:8325")! }

    func mailedCode(to email: String) throws -> String {
        for _ in 0..<50 {
            var search = URLComponents(url: mailpit.appendingPathComponent("api/v1/search"), resolvingAgainstBaseURL: false)!
            search.queryItems = [URLQueryItem(name: "query", value: "to:\(email)")]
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
        throw XCTSkip("no sign-in mail for \(email)")
    }

    func deleteMail() {
        var req = URLRequest(url: mailpit.appendingPathComponent("api/v1/messages"))
        req.httpMethod = "DELETE"
        let done = DispatchSemaphore(value: 0)
        URLSession.shared.dataTask(with: req) { _, _, _ in done.signal() }.resume()
        done.wait()
    }

    func testExplore() throws {
        let app = XCUIApplication()
        app.launchEnvironment["SPANWIRE_HUB_URL"] = env["SPANWIRE_HUB_URL"] ?? "http://localhost:3300"
        app.launchEnvironment["OS_ACTIVITY_DT_MODE"] = "NO"
        app.launch()
        let signIn = app.webViews.buttons["Sign in"]
        XCTAssertTrue(signIn.waitForExistence(timeout: 20))
        signIn.tap()
        let email = app.textFields["Email"]
        XCTAssertTrue(email.waitForExistence(timeout: 20))
        deleteMail()
        email.tap()
        email.typeText("phone@example.com\n")
        let code = app.textFields["Code"]
        XCTAssertTrue(code.waitForExistence(timeout: 20))
        code.tap()
        code.typeText(try mailedCode(to: "phone@example.com") + "\n")
        sleep(5)
        shot("x4-after-code")
        dump(app, "after-code")
        let allow = app.buttons["Allow"]
        XCTAssertTrue(allow.waitForExistence(timeout: 10))
        allow.tap()
        let bar = app.buttons["Open the side bar"]
        XCTAssertTrue(bar.waitForExistence(timeout: 20))
        bar.tap()
        sleep(2)
        shot("x6-sidebar")
        dump(app, "sidebar")
        let sessions = app.links["Sessions"].firstMatch
        if sessions.waitForExistence(timeout: 5) { sessions.tap() }
        sleep(4)
        shot("x7-sessions")
        dump(app, "sessions")
    }
}
