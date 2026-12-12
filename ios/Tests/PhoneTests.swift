import XCTest
@testable import Killjoy

final class PhoneTests: XCTestCase {
    func testRealNodeCreatesLocalRuleAndReopensOffline() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        func openNode() throws -> Device {
            try Device.open(dir: directory.path, deviceName: "Test", zone: "Etc/UTC",
                            platform: Host(), secrets: nil)
        }
        var device: Device? = try openNode()
        let now = Date().milliseconds
        let plan = try XCTUnwrap(device?.prepareSelection(start: now + 60_000, end: now + 1_860_000))
        XCTAssertEqual(selectionPhase(plan: plan), .upcoming)
        let id = try XCTUnwrap(device?.commitSelection(plan: plan))
        device = nil
        let reopened = try openNode()
        let rule = try XCTUnwrap(reopened.rules(at: now).first { $0.id == id })
        XCTAssertFalse(rule.inForce)
        XCTAssertTrue(rule.json.contains("local"))
        XCTAssertNil(try reopened.status().account)
        XCTAssertThrowsError(try reopened.prepareSelection(start: now, end: now + 60_000))
        XCTAssertEqual(selectionPhase(plan: Data()), .uncertain)
    }

    func testReportHasOnlyAllowlistedFlags() {
        XCTAssertEqual(Diagnostics(approved: true, monitored: false, connected: false, pending: true).text,
                       """
                       Killjoy for iPhone
                       Screen Time approved = true
                       Monitor registered = false
                       Relay connected = false
                       Changes waiting = true
                       """)
    }
}
