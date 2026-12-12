import DeviceActivity
import FamilyControls
import Foundation
import ManagedSettings

struct Block: Codable {
    let name: String
    let start: Date
    let end: Date
    let apps: Set<ApplicationToken>
    var plan: Data
    var ruleID: String?

    var activity: DeviceActivityName { DeviceActivityName(name) }
    var phase: SelectionPhase { selectionPhase(plan: plan) }

    var schedule: DeviceActivitySchedule {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = .current
        func components(_ date: Date) -> DateComponents {
            calendar.dateComponents([.year, .month, .day, .hour, .minute, .second], from: date)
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
    static let settings = ManagedSettingsStore(named: .init("selected"))
    enum Failure: Error { case unavailable, occupied, empty }

    static func locked<T>(_ work: (URL, Block?) throws -> T) throws -> T {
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
            ? try JSONDecoder().decode(Block.self, from: Data(contentsOf: file)) : nil
        return try work(file, existing)
    }

    static func save(_ block: Block, at file: URL) throws {
        guard !block.apps.isEmpty else { throw Failure.empty }
        try JSONEncoder().encode(block).write(to: file, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }

    static func reconcile(callback: DeviceActivityName? = nil,
                          refresh: ((Data) throws -> Data)? = nil) throws -> Block? {
        try locked { file, current in
            guard var block = current, callback == nil || callback == block.activity else { return current }
            guard !block.apps.isEmpty else { throw Failure.empty }
            if let refresh {
                let updated = try refresh(block.plan)
                if updated != block.plan {
                    block.plan = updated
                    try save(block, at: file)
                }
            }
            switch block.phase {
            case .active, .uncertain:
                if settings.shield.applications != block.apps { settings.shield.applications = block.apps }
            case .ended:
                if settings.shield.applications != nil { settings.shield.applications = nil }
            case .upcoming:
                break
            }
            return block
        }
    }
}
