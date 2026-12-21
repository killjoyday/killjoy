import XCTest

final class OnboardingTests: XCTestCase {
    func testFirstRun() {
        continueAfterFailure = false
        let app = XCUIApplication()
        app.launch()
        func capture(_ name: String) {
            let shot = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
            shot.name = name
            shot.lifetime = .keepAlways
            add(shot)
        }
        XCTAssertTrue(app.buttons["Set my first rule"].waitForExistence(timeout: 15))
        capture("Welcome")
        app.buttons["Set my first rule"].tap()
        XCTAssertTrue(app.buttons["Schedule block"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Schedule block"].isEnabled)
        capture("Schedule")
        app.buttons["Daily limit"].tap()
        app.buttons["Weekdays"].tap()
        XCTAssertFalse(app.buttons["Schedule block"].isEnabled)
        capture("Weekday limit")
        app.buttons["Back"].tap()
        app.buttons["Pair with another device"].tap()
        XCTAssertTrue(app.buttons["Get a pairing code"].exists)
        capture("Pairing")
        app.buttons["Back"].tap()
        app.buttons["View status"].tap()
        XCTAssertTrue(app.staticTexts["No block scheduled here."].waitForExistence(timeout: 10))
        capture("Status")
        app.buttons["Diagnostics"].tap()
        XCTAssertFalse(app.buttons["Share report"].exists)
        app.switches["Show a report"].switches.firstMatch.tap()
        XCTAssertTrue(app.buttons["Share report"].waitForExistence(timeout: 5))
        capture("Diagnostics")
    }
}
