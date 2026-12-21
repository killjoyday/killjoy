import DeviceActivity
import FamilyControls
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

extension PhoneTests {
    func testGrantsAreScopedAndExpireFromNodeTime() throws {
        let noRights = AccessDraft().choice(now: 100)
        XCTAssertTrue(noRights.read.isEmpty)
        XCTAssertFalse(noRights.addAllow || noRights.addBlock || noRights.retire)
        XCTAssertEqual(noRights.expiresAt, 2_592_000_100)
        let coach = AccessDraft(read: ["summary", "rules"], addBlock: true).choice(now: 100)
        XCTAssertEqual(coach.blockMaxRetireMs, 86_400_000)
        XCTAssertEqual(coach.read, ["rules", "summary"])
        XCTAssertFalse(coach.addAllow || coach.retire)
        XCTAssertFalse(try describeGrant(kind: "agent", grant: coach).isEmpty)
    }
}

extension PhoneTests {
    func testDelayedThresholdCannotConsumeAnotherDaysAllowance() throws {
        let now = Date()
        func block(_ name: String, _ slot: Int, _ minutes: Int?) -> Block {
            Block(name: name, start: now, end: now.addingTimeInterval(3600), slot: slot,
                  selection: FamilyActivitySelection(), allowance: minutes, plan: Data())
        }
        var blocks = [block("today", 0, 15), block("tomorrow", 1, 15), block("fixed", 2, nil)]
        XCTAssertFalse(LocalStore.markReached(DeviceActivityName("yesterday"), in: &blocks))
        XCTAssertFalse(LocalStore.markReached(DeviceActivityName("fixed"), in: &blocks))
        XCTAssertTrue(LocalStore.markReached(DeviceActivityName("today"), in: &blocks))
        XCTAssertFalse(LocalStore.markReached(DeviceActivityName("today"), in: &blocks))
        let saved = try JSONEncoder().encode(blocks)
        let restored = try JSONDecoder().decode([Block].self, from: saved)
        XCTAssertEqual(restored.map(\.reached), [true, false, false])
        XCTAssertTrue(restored[2].events.isEmpty)
        XCTAssertNotNil(restored[0].events[Block.limit])
    }
}

extension PhoneTests {
    func testOngoingSelectionAndWaysThrough() throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let node = try Device.open(dir: directory.path, deviceName: "Test", zone: "Etc/UTC",
                                   platform: Host(), secrets: nil)
        let now = Date().milliseconds
        let schedule = DraftSchedule(days: Data([1,2,3,4,5]), start: 1320, end: 360)
        let plan = try node.prepareRepeatingSelection(first: now + 60_000, schedule: schedule, zone: "Etc/UTC")
        var options = WayOptions()
        options.way = .wait
        let id = try node.commitSelectionWithExit(plan: plan, exit: options.draft(clients: []))
        let rule = try XCTUnwrap(node.rules(at: now).first { $0.id == id })
        XCTAssertEqual(rule.draft.exit?.opensMinutes, 10)
        XCTAssertEqual(rule.draft.retireDelayMs, 86_400_000)
        XCTAssertNil(try node.selectionLift(ruleId: id))
        options.way = .tag
        XCTAssertNil(options.draft(clients: []))
        options.way = .approval
        XCTAssertNil(options.draft(clients: []))
    }

    func testEarnedBonusHasAnIndependentCeiling() {
        let now = Date()
        let bonus = Bonus(selection: FamilyActivitySelection(), goal: 15, minutes: 10)
        var blocks = [Block(name: "budget", start: now, end: now.addingTimeInterval(3600),
                            slot: 0, selection: FamilyActivitySelection(), allowance: 20, bonus: bonus, plan: Data())]
        XCTAssertEqual(blocks[0].events.count, 3)
        let activity = blocks[0].activity
        XCTAssertTrue(LocalStore.markReached(activity, in: &blocks))
        XCTAssertTrue(blocks[0].limitReached)
        blocks[0].bonus?.earned = true
        XCTAssertFalse(blocks[0].limitReached)
        XCTAssertTrue(LocalStore.markReached(activity, event: Block.maximum, in: &blocks))
        XCTAssertTrue(blocks[0].limitReached)
    }
}

extension PhoneTests {
    func testCustomDaysUseMondayThroughSunday() throws {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(identifier: "Etc/UTC"))
        let monday = try XCTUnwrap(calendar.date(from: DateComponents(year: 2026, month: 12, day: 21)))
        let windows = try Frequency.custom.windows(start: monday, minutes: 30, days: 8,
            dailyLimit: true, chosen: [1, 7], calendar: calendar)
        XCTAssertEqual(windows.map { calendar.component(.day, from: $0.start) }, [21, 27, 28])
        XCTAssertTrue(try Frequency.custom.windows(start: monday, minutes: 30, days: 7,
            dailyLimit: false, calendar: calendar).isEmpty)
    }
}
