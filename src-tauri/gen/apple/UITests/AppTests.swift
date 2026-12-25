import XCTest

final class AppTests: XCTestCase {
    func testExplore() throws {
        let app = XCUIApplication()
        app.launchEnvironment["SPANWIRE_HUB_URL"] = ProcessInfo.processInfo.environment["SPANWIRE_HUB_URL"] ?? "http://localhost:3300"
        app.launch()
        let signIn = app.webViews.buttons["Sign in"]
        XCTAssertTrue(signIn.waitForExistence(timeout: 20))
        signIn.tap()
        sleep(6)
        let sheet = XCUIApplication(bundleIdentifier: "com.apple.SafariViewService")
        print("SHEET>>>\(sheet.debugDescription)<<<SHEET")
        print("APP>>>\(app.debugDescription)<<<APP")
    }
}
