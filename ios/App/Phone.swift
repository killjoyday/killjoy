import DeviceActivity
import FamilyControls
import Foundation
import ManagedSettings

final class Host: PlatformCallback {
    func capabilities() -> PlatformCapabilities {
        // The generic directive path cannot identify foreground apps on iOS.
        PlatformCapabilities(platform: "ios", observe: [], enforce: [])
    }
    func startObserving() {}
    func stopObserving() {}
    func networkTime() -> Int64? { nil }
    func apply(directive: PlatformDirective) -> ApplyOutcome {
        .unsupported(reason: "Only local Screen Time selections are supported.")
    }
    func onRulesChanged() {
        NotificationCenter.default.post(name: .rulesChanged, object: nil)
    }
}

extension Notification.Name {
    static let rulesChanged = Notification.Name("day.killjoy.rulesChanged")
}

extension Date {
    var milliseconds: Int64 { Int64(timeIntervalSince1970 * 1000) }
}

struct Snapshot {
    let status: DeviceStatus
    let pairing: PairingStateView
    let block: Block?
    let monitored: Bool
    let otherRules: Int

    var sync: String {
        if status.removed { return "Removed from account" }
        guard let account = status.account else { return "This iPhone only" }
        return account.connected ? "Connected" : "Offline"
    }
}

struct Diagnostics {
    let approved: Bool
    let monitored: Bool
    let connected: Bool
    let pending: Bool

    var text: String {
        """
        Killjoy for iPhone
        Screen Time approved = \(approved)
        Monitor registered = \(monitored)
        Relay connected = \(connected)
        Changes waiting = \(pending)
        """
    }
}

// All synchronous UniFFI and DeviceActivity work stays off the main actor.
actor Phone {
    private var device: Device?
    private let relay = "https://relay.killjoy.day"

    private func node() throws -> Device {
        if let device { return device }
        let files = FileManager.default
        var dir = try files.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                appropriateFor: nil, create: true).appendingPathComponent("Node")
        try files.createDirectory(at: dir, withIntermediateDirectories: true,
                                  attributes: [.protectionKey: FileProtectionType.completeUntilFirstUserAuthentication])
        var values = URLResourceValues()
        values.isExcludedFromBackup = true
        try dir.setResourceValues(values)
        let opened = try Device.open(dir: dir.path, deviceName: "iPhone", zone: TimeZone.current.identifier,
                                     platform: Host(), secrets: Keychain())
        try opened.start()
        device = opened
        return opened
    }

    func refresh() throws -> Snapshot {
        let core = try node()
        let status = try core.status()
        if status.zone != TimeZone.current.identifier { core.setZone(zone: TimeZone.current.identifier) }
        #if targetEnvironment(simulator)
        let block: Block? = nil
        let monitored = false
        #else
        let block = try LocalStore.reconcile(refresh: core.refreshSelection(plan:))
        let monitored = block.map { DeviceActivityCenter().activities.contains($0.activity) } ?? false
        #endif
        let others = core.rules(at: Date().milliseconds).filter { $0.id != block?.ruleID }
        return Snapshot(status: status, pairing: try core.pairingState(), block: block,
                        monitored: monitored, otherRules: others.count)
    }

    func pair() throws {
        _ = try node().startPairing(relay: relay, deviceName: "iPhone")
    }

    func cancelPairing() throws {
        _ = try node().cancelPairing()
    }

    func schedule(apps: Set<ApplicationToken>, start: Date, end: Date) throws {
        guard (1...50).contains(apps.count) else { throw LocalStore.Failure.empty }
        let core = try node()
        if case .waiting = try core.pairingState() { throw LocalStore.Failure.occupied }
        let plan = try core.prepareSelection(start: start.milliseconds, end: end.milliseconds)
        var block = Block(name: UUID().uuidString, start: start, end: end, apps: apps, plan: plan)
        let center = DeviceActivityCenter()
        try LocalStore.locked { file, previous in
            guard previous == nil || previous?.phase == .ended else { throw LocalStore.Failure.occupied }
            try LocalStore.save(block, at: file)
            do {
                try center.startMonitoring(block.activity, during: block.schedule)
            } catch {
                try FileManager.default.removeItem(at: file)
                throw error
            }
        }
        // From registration onward preserve the local block even if the node
        // cannot write. The status screen distinguishes this partial failure.
        block.ruleID = try core.commitSelection(plan: plan)
        try LocalStore.locked { file, current in
            guard current?.name == block.name else { throw LocalStore.Failure.occupied }
            try LocalStore.save(block, at: file)
        }
        _ = try LocalStore.reconcile()
    }

    func restoreMonitor() throws {
        guard let block = try LocalStore.reconcile(), block.phase != .ended else { return }
        try DeviceActivityCenter().startMonitoring(block.activity, during: block.schedule)
    }
}
