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

extension PhoneTests {
    func testWeekdaysSkipWeekendAndKeepWallTimeAcrossDST() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(identifier: "Australia/Melbourne"))
        let friday = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 10, day: 2, hour: 17)))
        let times = try Frequency.weekdays.windows(start: friday, minutes: 30, days: 4,
                                                   dailyLimit: false, calendar: calendar)
        XCTAssertEqual(times.count, 2)
        XCTAssertEqual(times.last?.start, friday.addingTimeInterval(71 * 3600))
        XCTAssertEqual(times.last?.duration, 1800)
        let limits = try Frequency.daily.windows(start: friday, minutes: 30, days: 3,
                                                 dailyLimit: true, calendar: calendar)
        XCTAssertEqual(limits.map(\.duration), [25200, 86400, 82800])
        XCTAssertEqual(limits[0].end, limits[1].start)
        XCTAssertThrowsError(try Frequency.once.windows(start: friday, minutes: 420, days: 1,
                                                        dailyLimit: true, calendar: calendar))
    }

    func testUsageWindowCannotBecomeSharedBlock() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let node = try Device.open(dir: directory.path, deviceName: "Test", zone: "Etc/UTC",
                                   platform: Host(), secrets: nil)
        let start = Date().milliseconds + 60_000
        let window = try node.prepareUsageWindow(start: start, end: start + 90_000_000)
        XCTAssertThrowsError(try node.commitSelection(plan: window))
        XCTAssertTrue(node.rules(at: start).isEmpty)
    }
}
