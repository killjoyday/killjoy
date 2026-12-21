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
    let blocks: [Block]
    let missing: Set<String>
    let links: [SelectionLink]
    let localRules: [RuleView]
    let otherRules: [RuleView]
    let clients: [DeviceInfoView]?
    let proposals: [ProposalView]?
    let requests: [UnlockRequestView]?
    let link: AccountLinkStateView
    var monitored: Bool { !blocks.isEmpty && missing.isEmpty }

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
        let rules = core.rules(at: Date().milliseconds)
        #if targetEnvironment(simulator)
        let blocks: [Block] = []
        let missing = Set<String>()
        #else
        let retired = Set((try? core.retiredSelections()) ?? [])
        let current = try LocalStore.reconcile(retired: retired, refresh: core.refreshSelection(plan:))
        let blocks = try updateLifts(current, rules: rules, core: core)
        let activities = Set(DeviceActivityCenter().activities)
        let missing = Set(blocks.filter { $0.phase != .ended && !activities.contains($0.activity) }.map(\.name))
        #endif
        let ids = Set(blocks.compactMap(\.ruleID))
        let others = rules.filter { !ids.contains($0.id) }
        return Snapshot(status: status, pairing: try core.pairingState(),
                        blocks: blocks.filter { $0.phase != .ended }.sorted { $0.start < $1.start },
                        missing: missing, links: (try? core.linkableSelections()) ?? [],
                        localRules: rules.filter { ids.contains($0.id) }, otherRules: others,
                        clients: status.account == nil ? nil : (try? core.devices()),
                        proposals: status.account == nil ? nil : (try? core.proposals()),
                        requests: status.account == nil ? nil : (try? core.unlockRequests(status: .open, forMe: true, ruleId: nil)),
                        link: try core.accountLinkState())
    }

    func link(create: Bool) throws {
        let core = try node()
        if create {
            _ = try core.startAccountCreate(accountsUrl: nil, deviceName: "iPhone", returnTo: nil)
        } else {
            _ = try core.startAccountSignIn(accountsUrl: nil, deviceName: "iPhone", returnTo: nil)
        }
    }

    func cancelLink() throws { _ = try node().cancelAccountLink() }

    func remove(_ client: DeviceInfoView) throws {
        guard client.canRemove && !client.thisDevice else { throw LocalStore.Failure.unavailable }
        _ = try node().revokeDevice(deviceId: client.id)
    }

    func inspect(_ code: String) throws -> PairingPreviewView {
        try node().inspectPairing(code: code)
    }

    func admit(_ code: String, preview: PairingPreviewView, draft: AccessDraft? = nil) throws {
        let current = try inspect(code)
        guard current.clientId == preview.clientId, current.kind == preview.kind, current.name == preview.name
        else { throw LocalStore.Failure.unavailable }
        let core = try node()
        if current.kind == "device" && draft == nil {
            _ = try core.acceptPairing(code: code)
        } else if let draft, ["app", "agent"].contains(current.kind) {
            let now = try core.status().now
            _ = try core.admitClient(code: code, kind: current.kind, grant: draft.choice(now: now))
        } else { throw LocalStore.Failure.unavailable }
    }

    func respond(_ proposal: ProposalView, accept: Bool) throws {
        let core = try node()
        if accept {
            _ = try core.acceptProposal(eventId: proposal.eventId)
        } else {
            try core.declineProposal(eventId: proposal.eventId, reason: nil)
        }
    }

    func answer(_ request: UnlockRequestView, grant: Bool) throws {
        _ = try node().answerUnlockRequest(requestEventId: request.eventId,
                                           decision: grant ? .grant : .decline, note: nil)
    }

    func pair() throws {
        _ = try node().startPairing(relay: relay, deviceName: "iPhone")
    }

    func cancelPairing() throws {
        _ = try node().cancelPairing()
    }

    func schedule(selection: FamilyActivitySelection, windows: [DateInterval], allowance: Int?, repeating: RepeatWindow?, exit: DraftExit?, bonus: Bonus? = nil, linked: SelectionLink? = nil) throws {
        if let bonus {
            guard let allowance, repeating == nil, bonus.selection.valid,
                  bonus.goal > 0, bonus.minutes > 0, !bonus.earned, !bonus.exhausted,
                  windows.allSatisfy({ $0.duration > Double(allowance + bonus.minutes) * 60 })
            else { throw LocalStore.Failure.empty }
        }
        guard selection.valid, !windows.isEmpty else { throw LocalStore.Failure.empty }
        let core = try node()
        if case .waiting = try core.pairingState() { throw LocalStore.Failure.occupied }
        if case .waiting = try core.accountLinkState() { throw LocalStore.Failure.occupied }
        let center = DeviceActivityCenter()
        let existing = try LocalStore.reconcile(refresh: core.refreshSelection(plan:))
        let current = existing.filter { $0.phase != .ended }
        let free = (0..<LocalStore.capacity).filter { slot in !current.contains { $0.slot == slot } }
        guard free.count >= windows.count else { throw LocalStore.Failure.occupied }
        let additions = try zip(free, windows).map { slot, window in
            let start = window.start.milliseconds
            let end = window.end.milliseconds
            let plan: Data
            if let linked {
                guard let fresh = try core.linkableSelections().first(where: { $0.ruleId == linked.ruleId }),
                      fresh.zone == linked.zone && fresh.schedule == linked.schedule,
                      !current.contains(where: { $0.ruleID == linked.ruleId })
                else { throw LocalStore.Failure.unavailable }
                plan = fresh.plan
            } else if let repeating, allowance != nil {
                plan = try core.repeatingAllowance(first: start, weekdays: repeating.weekdays, zone: repeating.zone)
            } else if let repeating {
                let schedule = DraftSchedule(days: repeating.days,
                                             start: UInt16(repeating.start), end: UInt16(repeating.end))
                plan = try core.prepareRepeatingSelection(first: start, schedule: schedule, zone: repeating.zone)
            } else if allowance != nil {
                plan = try core.prepareUsageWindow(start: start, end: end)
            } else {
                plan = try core.prepareSelection(start: start, end: end)
            }
            return Block(name: UUID().uuidString, start: window.start, end: window.end, slot: slot,
                         selection: selection, allowance: allowance, bonus: bonus, plan: plan, ruleID: linked?.ruleId, repeating: repeating, linked: linked != nil)
        }
        let expired = existing.filter { $0.phase == .ended }.flatMap { [$0.activity, $0.relock] }
        if !expired.isEmpty { center.stopMonitoring(expired) }
        try LocalStore.locked { file, latest in
            guard latest.map(\.name) == existing.map(\.name) else { throw LocalStore.Failure.occupied }
            let retained = latest.filter { block in current.contains { $0.name == block.name } }
            try LocalStore.save(retained + additions, at: file)
            do {
                for block in additions { try register(block, center) }
            } catch {
                center.stopMonitoring(additions.map(\.activity))
                try LocalStore.save(retained, at: file)
                throw error
            }
        }
        _ = try LocalStore.reconcile()
        // Merge IDs into the latest state so a concurrent threshold is never lost.
        if allowance == nil && linked == nil {
            for block in additions {
                let id = try core.commitSelectionWithExit(plan: block.plan, exit: exit)
                try LocalStore.locked { file, latest in
                    var updated = latest
                    guard let index = updated.firstIndex(where: { $0.name == block.name })
                    else { throw LocalStore.Failure.unavailable }
                    updated[index].ruleID = id
                    try LocalStore.save(updated, at: file)
                }
            }
        }
    }

    func retireLocal(_ name: String, cancel: Bool) throws {
        let now = Date().milliseconds
        let plan = cancel ? nil : try node().prepareUsageWindow(start: now, end: now + 86_400_000)
        try LocalStore.locked { file, blocks in
            guard let i = blocks.firstIndex(where: { $0.name == name && $0.ruleID == nil && $0.repeating != nil })
            else { throw LocalStore.Failure.unavailable }
            var updated = blocks
            updated[i].retirement = plan
            try LocalStore.save(updated, at: file)
        }
    }

    func accountUsage() throws -> DayStats { try node().day(at: Date().milliseconds) }

    func retirement(_ id: String, cancel: Bool) throws {
        let core = try node()
        if cancel {
            try core.keepRule(ruleId: id, at: Date().milliseconds)
        } else {
            _ = try core.retireRule(ruleId: id, at: Date().milliseconds)
        }
    }

    func useExit(_ id: String, tag: String? = nil, approval: Bool = false) throws {
        let core = try node()
        if let tag {
            try core.scanTag(ruleId: id, tag: tag, at: Date().milliseconds)
        } else if approval {
            _ = try core.requestUnlock(ruleId: id, note: nil, expiresInMs: nil)
        } else {
            try core.askExit(ruleId: id, at: Date().milliseconds)
        }
    }

    // A grant opens only after a separate wakeup has been registered. If
    // Screen Time refuses, leave the original shields and retry on refresh.
    private func updateLifts(_ blocks: [Block], rules: [RuleView], core: Device) throws -> [Block] {
        let center = DeviceActivityCenter()
        let registered = Set(center.activities)
        var changed = false
        for block in blocks where block.phase == .active && block.allowance == nil {
            guard let id = block.ruleID else { continue }
            let rule = rules.first { $0.id == id }
            let until = rule?.lifted == true ? rule?.liftedUntil : nil
            if until == nil && block.lift == nil { continue }
            if until != nil && until == block.liftedUntil && registered.contains(block.relock) && block.openNow { continue }
            var grant: Data?
            if let until, until > Date().milliseconds, let plan = try? core.selectionLift(ruleId: id) {
                let date = Date(timeIntervalSince1970: Double(until) / 1000 + 2)
                func parts(_ date: Date) -> DateComponents {
                    Calendar.current.dateComponents([.year,.month,.day,.hour,.minute,.second], from: date)
                }
                let alarm = DeviceActivitySchedule(intervalStart: parts(date),
                    intervalEnd: parts(date.addingTimeInterval(960)), repeats: false)
                do {
                    try center.startMonitoring(block.relock, during: alarm)
                    grant = plan
                } catch { grant = nil }
            }
            try LocalStore.locked { file, latest in
                var updated = latest
                guard let i = updated.firstIndex(where: { $0.name == block.name }) else { return }
                updated[i].lift = grant
                updated[i].liftedUntil = grant == nil ? nil : until
                try LocalStore.save(updated, at: file)
                updated[i].apply()
                changed = true
            }
        }
        return changed ? try LocalStore.reconcile() : blocks
    }

    private func register(_ block: Block, _ center: DeviceActivityCenter) throws {
        try center.startMonitoring(block.activity, during: block.schedule, events: block.events)
    }

    func restoreMonitor() throws {
        let center = DeviceActivityCenter()
        let registered = Set(center.activities)
        for block in try LocalStore.reconcile() where block.phase != .ended && !registered.contains(block.activity) {
            try register(block, center)
        }
    }
}
