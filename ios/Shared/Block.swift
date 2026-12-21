import DeviceActivity
import FamilyControls
import Foundation
import ManagedSettings

struct Bonus: Codable {
    let selection: FamilyActivitySelection
    let goal: Int
    let minutes: Int
    var earned = false
    var exhausted = false
}

struct Block: Codable {
    let name: String
    let start: Date
    let end: Date
    let slot: Int
    let selection: FamilyActivitySelection
    let allowance: Int?
    var bonus: Bonus?
    var reached = false
    var plan: Data
    var ruleID: String?
    var repeating: RepeatWindow?
    var lift: Data?
    var liftedUntil: Int64?
    var retired: Bool?
    var reachedDay: Int64?
    var retirement: Data?
    var linked: Bool?

    var limitReached: Bool {
        if let bonus { return allowanceExhausted(base: reached, earned: bonus.earned, maximum: bonus.exhausted) }
        guard repeating != nil && allowance != nil else { return reached }
        guard let day = selectionDay(plan: plan) else { return true }
        return reached && (reachedDay == nil || reachedDay == day)
    }

    var openNow: Bool { lift.map { selectionPhase(plan: $0) == .active } ?? false }
    var relock: DeviceActivityName { DeviceActivityName("resume-" + name) }

    var activity: DeviceActivityName { DeviceActivityName(name) }
    var phase: SelectionPhase { retired == true || retirement.map({ selectionPhase(plan: $0) == .ended }) == true ? .ended : selectionPhase(plan: plan) }

    static let limit = DeviceActivityEvent.Name("limit")
    static let goal = DeviceActivityEvent.Name("earn")
    static let maximum = DeviceActivityEvent.Name("maximum")
    var events: [DeviceActivityEvent.Name: DeviceActivityEvent] {
        guard let allowance else { return [:] }
        func event(_ targets: FamilyActivitySelection, minutes: Int) -> DeviceActivityEvent {
            DeviceActivityEvent(applications: targets.applicationTokens, categories: targets.categoryTokens,
                                webDomains: targets.webDomainTokens, threshold: DateComponents(minute: minutes))
        }
        var result = [Self.limit: event(selection, minutes: allowance)]
        if let bonus {
            result[Self.goal] = event(bonus.selection, minutes: bonus.goal)
            result[Self.maximum] = event(selection, minutes: allowance + bonus.minutes)
        }
        return result
    }

    // Reuse a bounded pool of stores. Each registration has a fresh callback ID.
    func apply() {
        let store = ManagedSettingsStore(named: .init("block-\(slot)"))
        switch phase {
        case .ended:
            store.clearAllSettings()
        case .upcoming:
            if repeating != nil { store.clearAllSettings() }
            return
        case .active where openNow:
            store.clearAllSettings()
        case .active where allowance != nil && !limitReached:
            if repeating != nil || bonus?.earned == true { store.clearAllSettings() }
        case .active, .uncertain:
            let categories = selection.categoryTokens
            if !selection.applicationTokens.isEmpty { store.shield.applications = selection.applicationTokens }
            if !selection.webDomainTokens.isEmpty { store.shield.webDomains = selection.webDomainTokens }
            if !categories.isEmpty {
                store.shield.applicationCategories = .specific(categories)
                store.shield.webDomainCategories = .specific(categories)
            }
        }
    }

    var schedule: DeviceActivitySchedule {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        func components(_ date: Date) -> DateComponents {
            calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
        }
        if let repeating {
            return repeating.schedule
        }
        return DeviceActivitySchedule(intervalStart: components(start),
                                      // Let the Rust deadline pass before the one end callback.
                                      intervalEnd: components(end.addingTimeInterval(2)), repeats: false)
    }
}

// The monitor and app serialize reads and shield changes. A late end for an
// earlier schedule must never clear a newer one. Missing data leaves shields alone.
enum LocalStore {
    static let group = "group.day.killjoy.ios"
    static let capacity = 18
    enum Failure: Error { case unavailable, occupied, empty }

    static func locked<T>(_ work: (URL, [Block]) throws -> T) throws -> T {
        let files = FileManager.default
        guard var folder = files.containerURL(forSecurityApplicationGroupIdentifier: group)
        else { throw Failure.unavailable }
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        folder.appendPathComponent("Schedule", isDirectory: true)
        try files.createDirectory(at: folder, withIntermediateDirectories: true,
                                  attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
        try folder.setResourceValues(values)
        let fd = open(folder.appendingPathComponent("lock").path, O_RDWR | O_CREAT, 0o600)
        guard fd >= 0 else { throw Failure.unavailable }
        defer { close(fd) }
        guard flock(fd, LOCK_EX) == 0 else { throw Failure.unavailable }
        let file = folder.appendingPathComponent("block")
        let existing = files.fileExists(atPath: file.path)
            ? try JSONDecoder().decode([Block].self, from: Data(contentsOf: file)) : []
        guard Set(existing.map(\.slot)).count == existing.count,
              existing.allSatisfy({ (0..<capacity).contains($0.slot) && $0.selection.valid })
        else { throw Failure.unavailable }
        return try work(file, existing)
    }

    static func save(_ blocks: [Block], at file: URL) throws {
        try JSONEncoder().encode(blocks).write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    // A stale threshold must not consume another registration’s allowance.
    static func markReached(_ activity: DeviceActivityName, event: DeviceActivityEvent.Name = Block.limit, in blocks: inout [Block]) -> Bool {
        guard let i = blocks.firstIndex(where: { $0.activity == activity }),
              blocks[i].allowance != nil else { return false }
        if event == Block.maximum && blocks[i].bonus != nil {
            blocks[i].bonus?.exhausted = true
            return true
        }
        if event == Block.goal && blocks[i].bonus != nil && blocks[i].phase == .active {
            blocks[i].bonus?.earned = true
            return true
        }
        guard event == Block.limit else { return false }
        let day = selectionDay(plan: blocks[i].plan)
        if blocks[i].reached && (blocks[i].reachedDay == nil || blocks[i].reachedDay == day) { return false }
        blocks[i].reachedDay = day
        blocks[i].reached = true
        return true
    }

    static func reconcile(callback: DeviceActivityName? = nil, event: DeviceActivityEvent.Name? = nil,
                          retired: Set<String> = [],
                          refresh: ((Data) throws -> Data)? = nil) throws -> [Block] {
        try locked { file, current in
            var blocks = current
            var changed = false
            if let event, let callback { changed = markReached(callback, event: event, in: &blocks) }
            for i in blocks.indices where callback == nil || callback == blocks[i].activity || callback == blocks[i].relock {
                if let id = blocks[i].ruleID, retired.contains(id), blocks[i].retired != true {
                    blocks[i].retired = true
                    changed = true
                }
                if let refresh {
                    if let retirement = blocks[i].retirement {
                        let updated = try refresh(retirement)
                        if updated != retirement { blocks[i].retirement = updated; changed = true }
                    }
                    let plan = try refresh(blocks[i].plan)
                    if plan != blocks[i].plan {
                        blocks[i].plan = plan
                        changed = true
                    }
                }
            }
            if changed {
                do { try save(blocks, at: file) }
                catch {
                    // A failed write must never grant a bonus or release a shield.
                    if let callback, event == Block.limit || event == Block.maximum {
                        blocks.first { $0.activity == callback && $0.limitReached }?.apply()
                    }
                    throw error
                }
            }
            for block in blocks where callback == nil || callback == block.activity || callback == block.relock {
                block.apply()
            }
            return blocks
        }
    }
}

extension FamilyActivitySelection {
    var count: Int { applicationTokens.count + categoryTokens.count + webDomainTokens.count }
    var valid: Bool { (1...50).contains(count) }
}

struct RepeatWindow: Codable {
    let start: Int
    let end: Int
    let days: Data
    var weekdays: Bool { days == Data([1,2,3,4,5]) }
    let zone: String

    var schedule: DeviceActivitySchedule {
        func parts(_ minutes: Int, _ seconds: Int) -> DateComponents {
            DateComponents(timeZone: TimeZone(identifier: zone), hour: minutes / 60,
                           minute: minutes % 60, second: seconds)
        }
        if start == 0 && end == 0 {
            return DeviceActivitySchedule(intervalStart: parts(0, 0), intervalEnd: parts(1439, 59), repeats: true)
        }
        // The engine filters weekends and handles windows spanning midnight.
        return DeviceActivitySchedule(intervalStart: parts(start, 0), intervalEnd: parts(end, 2), repeats: true)
    }
}
