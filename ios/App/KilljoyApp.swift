import DeviceActivity
import FamilyControls
import ManagedSettings
import SwiftUI

@main
struct KilljoyApp: App {
    var body: some Scene { WindowGroup { Home() } }
}

private enum Page { case welcome, pairing, rule, status, diagnostics, account, devices, usage, inbox, bind }

struct Home: View {
    @Environment(\.scenePhase) private var scene
    @AppStorage("started") private var started = false
    @State private var phone = Phone()
    @State private var snapshot: Snapshot?
    @State private var page: Page = .welcome
    @State private var approved = false
    @State private var busy = false
    @State private var message: String?
    @State private var picker = false
    @State private var earning = false
    @State private var choosingGoal = false
    @State private var goalSelection = FamilyActivitySelection()
    @State private var goalMinutes = 20
    @State private var bonusMinutes = 10
    private var bonus: Bonus? {
        guard earning && limit && !ongoing else { return nil }
        return Bonus(selection: goalSelection, goal: goalMinutes, minutes: bonusMinutes)
    }
    private var invalidBonus: Bool {
        guard let bonus else { return false }
        return !bonus.selection.valid || windows.contains { $0.duration <= Double(allowance + bonus.minutes + bonus.goal) * 60 }
    }
    @State private var selection = FamilyActivitySelection()
    @State private var draft = FamilyActivitySelection()
    @State private var start = Date().addingTimeInterval(300)
    @State private var minutes = 30
    @State private var allowance = 30
    @State private var showReport = false

    @State private var frequency = Frequency.once
    @State private var days = 7
    @State private var chosen: Set<UInt8> = []
    @State private var limit = false
    @State private var continuous = false
    @State private var options = WayOptions()
    @State private var reader = TagReader()
    @State private var binding: SelectionLink?
    @State private var totals: DayStats?
    private var ongoing: Bool { continuous && frequency != .once }
    private var approvers: [DeviceInfoView] {
        (snapshot?.clients ?? []).filter { $0.valid && ($0.kind != "device" || $0.personId != snapshot?.status.personId) }
    }
    private var way: DraftExit? { limit ? nil : options.draft(clients: approvers) }
    private var repeatWindow: RepeatWindow? {
        guard ongoing, let first = windows.first else { return nil }
        let calendar = Calendar.current
        let minute = calendar.component(.hour, from: first.start) * 60 + calendar.component(.minute, from: first.start)
        return RepeatWindow(start: limit ? 0 : minute, end: limit ? 0 : (minute + minutes) % 1440,
                            days: frequency == .custom ? Data(chosen.sorted()) : frequency == .weekdays ? Data([1,2,3,4,5]) : Data(), zone: calendar.timeZone.identifier)
    }
    @State private var removing: DeviceInfoView?
    private var occupied: Bool { snapshot?.blocks.isEmpty == false }
    private var linking: Bool {
        if case .waiting = snapshot?.link { return true }
        return false
    }
    private var pairingPending: Bool {
        if case .waiting = snapshot?.pairing { return true }
        return false
    }
    private var windows: [DateInterval] {
        var from = start
        if ongoing && limit {
            let calendar = Calendar.current
            guard let tomorrow = calendar.dateInterval(of: .day, for: Date())?.end else { return [] }
            from = max(tomorrow, calendar.startOfDay(for: start))
        }
        let intervals = (try? frequency.windows(start: from, minutes: limit ? allowance : minutes,
                                                 days: ongoing ? 7 : days, dailyLimit: limit, chosen: chosen)) ?? []
        return ongoing ? Array(intervals.prefix(1)) : intervals
    }
    private var available: Int { LocalStore.capacity - (snapshot?.blocks.count ?? 0) }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                HStack {
                    Image("Stamp").resizable().frame(width: 35, height: 35).accessibilityHidden(true)
                    Text("killjoy").font(.brand(31, bold: true)).tracking(-1.1)
                    Spacer()
                    if busy { ProgressView() }
                    if page != .welcome && page != .status && !pairingPending && !linking {
                        Button("Back") { go(started ? .status : .welcome) }.underline()
                    }
                }.padding(.bottom, 25)
                if let message {
                    Text(message).foregroundStyle(Color.stop).accessibilityIdentifier("problem")
                }
                switch page {
                case .welcome: welcome
                case .pairing: pairing
                case .rule: rule
                case .status: status
                case .diagnostics: diagnostics
                case .account: account
                case .devices: devices
                case .bind: bind
                case .usage: usage
                case .inbox:
                    title("Proposals")
                    Inbox(proposals: snapshot?.proposals, phone: phone) { await refresh() }
                }
            }.padding(24).disabled(busy)
        }
        .background(Color.page.ignoresSafeArea())
        .foregroundStyle(Color.ink).tint(Color.ink).font(.brand(18))
        .familyActivityPicker(isPresented: $picker, selection: $draft)
        .onChange(of: picker) { _, showing in
            if !showing {
                if draft.count <= 50 {
                    if choosingGoal { goalSelection = draft } else { selection = draft }
                    message = nil
                } else {
                    message = "Choose up to 50 apps, categories or websites in total."
                }
            }
        }
        .task {
            if started { page = .status }
            await refresh()
            if occupied { started = true; page = .status }
            if pairingPending { page = .pairing }
            if linking { page = .account }
        }
        .task(id: scene) {
            guard scene == .active else { return }
            while !Task.isCancelled {
                if !busy { await refresh() }
                try? await Task.sleep(for: .seconds((page == .pairing || page == .account) ? 2 : 10))
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .rulesChanged)) { _ in
            if !busy && scene == .active { Task { await refresh() } }
        }
    }

    private func go(_ next: Page) {
        if next == .rule {
            start = Date().addingTimeInterval(300)
            minutes = 30
            allowance = 30
            frequency = .once
            days = 7
            limit = false
            continuous = false
            options = WayOptions()
            earning = false
            goalSelection = FamilyActivitySelection()
        }
        message = nil
        showReport = false
        page = next
    }

    private func refresh() async {
        #if !targetEnvironment(simulator)
        approved = AuthorizationCenter.shared.authorizationStatus == .approved
        #endif
        do {
            snapshot = try await phone.refresh()
            if page == .account, case .done = snapshot?.link {
                started = true
                go(.status)
            }
            if page == .pairing, case .done = snapshot?.pairing {
                started = true
                go(.status)
            }
        } catch {
            message = "Killjoy couldn’t read this iPhone’s saved state. Unlock the phone and try again."
        }
    }

    private func run(_ failure: String, _ work: @escaping () async throws -> Void) {
        busy = true
        message = nil
        Task {
            do { try await work() }
            catch { message = failure }
            await refresh()
            busy = false
        }
    }

    private func title(_ text: String) -> some View {
        Text(text).font(.brand(43, bold: true)).tracking(-1.3).lineSpacing(-2)
            .accessibilityAddTraits(.isHeader)
    }

    private var welcome: some View {
        Group {
            title("What should be off limits?")
            Text("Block distractions on a schedule or give yourself a daily allowance.")
            Fact("App choices", "Only on this iPhone")
            Fact("Usage reports", "On this iPhone")
            Text("Already use Killjoy? Sign in or pair first. A local block has to finish before you can join an account.")
                .foregroundStyle(Color.soft)
            Button("Set my first rule") { go(.rule) }.buttonStyle(Primary())
            Button("Sign in or create an account") { go(.account) }.underline()
            Button("Pair with another device") { go(.pairing) }.underline()
            Button("View status") { go(.status) }.underline()
        }
    }

    @ViewBuilder private var pairing: some View {
        title("Pair this iPhone")
        if case let .waiting(code, expires) = snapshot?.pairing {
            Text("Enter this code on a device that can add devices to your Killjoy account.")
            Text(code).font(.brand(34, bold: true)).textSelection(.enabled).privacySensitive()
            Text("Expires \(Date(timeIntervalSince1970: Double(expires) / 1000), style: .time)")
            Button("Cancel pairing") {
                run("Couldn’t cancel. Check the connection and try again.") { try await phone.cancelPairing() }
            }.underline()
        } else {
            Text("Your devices share encrypted rules through the Killjoy relay. Apple’s app selections stay here.")
            if case .failed = snapshot?.pairing { Text("Pairing didn’t finish. Get a fresh code to try again.") }
            Button("Get a pairing code") {
                run("Couldn’t start pairing. Check your connection and any unfinished blocks.") { try await phone.pair() }
            }.buttonStyle(Primary()).disabled(occupied || snapshot == nil)
        }
    }

    @ViewBuilder private var permission: some View {
        #if targetEnvironment(simulator)
        Text("Simulator preview. Screen Time permission, picking apps and blocking need an iPhone.")
            .foregroundStyle(Color.soft)
        #else
        if !approved {
            Text("Allow individual Screen Time access to shield apps you pick. You can revoke access in Settings or remove Killjoy.")
            Button("Allow Screen Time") {
                run("Screen Time isn’t approved. Check Screen Time in Settings before trying again.") {
                    try await AuthorizationCenter.shared.requestAuthorization(for: .individual)
                }
            }.buttonStyle(Primary())
            Link("Open Settings", destination: URL(string: UIApplication.openSettingsURLString)!).underline()
        }
        #endif
    }

    @ViewBuilder private var rule: some View {
        title("Set a rule")
        permission
        Picker("Rule", selection: $limit) {
            Text("Block").tag(false)
            Text("Daily limit").tag(true)
        }.pickerStyle(.segmented)
        Button {
            choosingGoal = false
            draft = selection
            picker = true
        } label: {
            Fact("Apps, categories & sites", selection.count == 0 ? "Choose ›" : "\(selection.count) selected ›")
        }.disabled(!approved)
        if ongoing && limit {
            DatePicker("First full day", selection: $start, in: Date()..., displayedComponents: .date)
            Text("Counting starts at midnight, no earlier than tomorrow.")
        } else {
            DatePicker("Starts", selection: $start, in: Date()..., displayedComponents: [.date, .hourAndMinute])
        }
        if limit {
            Stepper("Allow \(allowance) minutes", value: $allowance, in: 5...1380, step: 5)
        } else {
            Stepper("Block for \(minutes) minutes", value: $minutes, in: 15...1380, step: 15)
        }
        Picker("Repeat", selection: $frequency) {
            ForEach(Frequency.allCases, id: \.self) { value in Text(value.rawValue).tag(value) }
        }.pickerStyle(.segmented)
        if frequency == .custom {
            ForEach(1...7, id: \.self) { day in
                Toggle(Calendar.current.weekdaySymbols[day % 7], isOn: Binding(
                    get: { chosen.contains(UInt8(day)) },
                    set: { selected in
                        if selected { chosen.insert(UInt8(day)) }
                        else { chosen.remove(UInt8(day)) }
                    }))
            }
        }
        if frequency != .once {
            Toggle("Repeat until retired", isOn: $continuous)
            if !ongoing { Stepper("Over \(days) calendar days", value: $days, in: 2...14) }
        }
        if let schedule = repeatWindow, let first = windows.first {
            Fact("First block", first.start.formatted(date: .abbreviated, time: .shortened))
            Text("Repeats in \(schedule.zone). Removal takes 24 hours. Reopen Killjoy after the delay.")
        } else if let last = windows.last {
            DisclosureGroup("Review \(windows.count) scheduled intervals") {
                ForEach(windows, id: \.start) { window in
                    Fact(window.start.formatted(date: .abbreviated, time: .shortened),
                         window.end.formatted(date: .abbreviated, time: .shortened))
                }
            }
            Fact("Ends", last.end.formatted(date: .abbreviated, time: .shortened))
        } else {
            Text("Choose a window with enough time before midnight and at least one matching day.")
        }
        if windows.count > available { Text("Room for \(available) more scheduled intervals.") }
        if limit {
            Text("Screen Time counts the selection together from the start time. Once you reach the limit it blocks until midnight. Later days start at midnight. Usage stays here.")
        }
        if limit && !ongoing {
            Toggle("Earn extra time", isOn: $earning)
            if earning {
                Button("Choose earning activities (\(goalSelection.count))") {
                    choosingGoal = true
                    draft = goalSelection
                    picker = true
                }.disabled(!approved)
                Stepper("Use for \(goalMinutes) minutes", value: $goalMinutes, in: 5...180, step: 5)
                Stepper("Earn \(bonusMinutes) extra minutes", value: $bonusMinutes, in: 5...60, step: 5)
                Text("Once per interval. Choose activities outside the limited group so you can still earn time after it closes.")
                if invalidBonus { Text("Choose earning activities and leave enough time before midnight.") }
            }
        }
        if !limit {
            WaysEditor(options: $options, clients: approvers) {
                reader.scan { id in
                    if let id { options.tag = id }
                    else { message = "No tag read. Check NFC support and try again." }
                }
            }
        }
        Text("Screen Time may apply changes when you next use the phone.")
            .foregroundStyle(Color.soft)
        Button("Schedule block") {
            let intervals = windows
            run("Couldn’t finish setup. Check status before trying again.") {
                try await phone.schedule(selection: selection, windows: intervals, allowance: limit ? allowance : nil,
                                         repeating: repeatWindow, exit: way, bonus: bonus)
                started = true
                selection = FamilyActivitySelection()
                go(.status)
            }
        }.buttonStyle(Primary()).disabled(!approved || !selection.valid || windows.isEmpty ||
            invalidBonus || windows.count > available || (!limit && options.way != .none && way == nil) || snapshot == nil || (!(ongoing && limit) && start < Date()))
    }

    @ViewBuilder private var status: some View {
        title("This iPhone")
        if !occupied && snapshot != nil { Text("No block scheduled here.") }
        Button(occupied ? "Add another rule" : "Set a rule") { go(.rule) }
            .buttonStyle(Primary()).disabled(available == 0)
        if approved || snapshot?.status.account != nil { Button("View usage") { go(.usage) }.underline() }
        if occupied && !approved { permission }
        if let snapshot {
            if !snapshot.missing.isEmpty {
                Text("Monitoring is missing. Limits may miss usage while monitoring is off.").foregroundStyle(Color.stop)
                Button("Restore monitoring") {
                    run("Couldn’t restore monitoring. Check Screen Time access.") { try await phone.restoreMonitor() }
                }.underline().disabled(!approved)
            }
            ForEach(snapshot.blocks, id: \.name) { block in
                blockRow(block, missing: snapshot.missing.contains(block.name))
            }
        }
        Fact("Screen Time", approved ? "Approved" : "Unavailable")
        Fact("Sync", snapshot?.sync ?? "Checking…")
        if let snapshot, snapshot.status.outbox > 0 { Fact("Waiting to sync", String(snapshot.status.outbox)) }
        if !started { Button("Back to setup") { go(.welcome) }.underline() }
        if let requests = snapshot?.requests, !requests.isEmpty {
            Fact("Unlock requests", String(requests.count))
        }
        if snapshot?.status.account != nil {
            Button("Proposals (\(snapshot?.proposals?.count ?? 0))") { go(.inbox) }.underline()
            Button("Devices, apps and rules") { go(.devices) }.underline()
        }
        if !occupied && (snapshot?.status.account == nil || snapshot?.status.removed == true) {
            Button("Sign in or create an account") { go(.account) }.underline()
            Button("Pair with another device") { go(.pairing) }.underline()
        }
        Button("Diagnostics") { go(.diagnostics) }.underline()
    }

    private func blockRow(_ block: Block, missing: Bool) -> some View {
        let counting = block.allowance != nil && !block.limitReached && block.phase == .active
        return VStack(alignment: .leading, spacing: 10) {
            Text(missing ? "Monitor missing" : block.openNow ? "Temporarily open" : counting && approved ? "Counting usage" : phaseLabel(block.phase))
                .font(.brand(22, bold: true))
            if let allowance = block.allowance { Text("\(allowance) min limit · this iPhone only") }
            if let bonus = block.bonus {
                Text(bonus.exhausted ? "Bonus used" : bonus.earned ? "Earned \(bonus.minutes) min" : "Earn \(bonus.minutes) min with \(bonus.goal) min of activity")
                DisclosureGroup("Earning activities") {
                    ForEach(Array(bonus.selection.applicationTokens), id: \.self) { Label($0) }
                    ForEach(Array(bonus.selection.categoryTokens), id: \.self) { Label($0) }
                    ForEach(Array(bonus.selection.webDomainTokens), id: \.self) { Label($0) }
                }.privacySensitive()
            }
            if let repeatWindow = block.repeating {
                Text(repeatWindow.days.isEmpty ? "Every day" : repeatWindow.weekdays ? "Weekdays" :
                     repeatWindow.days.map { Calendar.current.shortWeekdaySymbols[Int($0) % 7] }.joined(separator: ", "))
                if block.linked == true {
                    Text(snapshot?.localRules.first(where: { $0.id == block.ruleID })?.draft.name ?? "Linked account schedule")
                }
                if block.allowance != nil {
                    Text("Midnight to midnight · \(repeatWindow.zone)")
                } else {
                    Text(String(format: "%02d:%02d – %02d:%02d · %@", repeatWindow.start / 60, repeatWindow.start % 60,
                                repeatWindow.end / 60, repeatWindow.end % 60, repeatWindow.zone))
                }
            } else {
                Text("\(block.start.formatted(date: .abbreviated, time: .shortened)) – \(block.end.formatted(date: .abbreviated, time: .shortened))")
            }
            if let rule = snapshot?.localRules.first(where: { $0.id == block.ruleID }) {
                controls(rule, block: block)
            }
            DisclosureGroup("\(block.selection.count) selected") {
                ForEach(Array(block.selection.applicationTokens), id: \.self) { Label($0) }
                ForEach(Array(block.selection.categoryTokens), id: \.self) { Label($0) }
                ForEach(Array(block.selection.webDomainTokens), id: \.self) { Label($0) }
            }.privacySensitive()
            if block.ruleID == nil && block.repeating != nil {
                Button(block.retirement == nil ? "Retire after 24 hours" : "Keep rule") {
                    run("Couldn’t change retirement.") { try await phone.retireLocal(block.name, cancel: block.retirement != nil) }
                }
            }
            if block.allowance == nil && block.ruleID == nil { Text("Local only. Couldn’t confirm the rule was saved.") }
        }.padding().background(Color.line.opacity(0.4), in: RoundedRectangle(cornerRadius: 12))
    }

    @ViewBuilder private func controls(_ rule: RuleView, block: Block) -> some View {
        if let way = rule.draft.exit, block.phase == .active {
            if let cap = way.cap {
                Text("Used \(rule.exit?.used ?? 0) of \(cap.count) · opens for \(way.opensMinutes) min")
            }
            if block.openNow, let end = block.liftedUntil {
                Text("Closes \(Date(timeIntervalSince1970: Double(end) / 1000), style: .time)")
            } else if rule.lifted {
                Text("Couldn’t schedule the return of this block. Access stays closed.")
            } else if rule.exit?.waitingForRelay != nil {
                Text("Waiting for sync")
            } else if let opens = rule.exit?.opensAt {
                Text("Reopen Killjoy at \(Date(timeIntervalSince1970: Double(opens) / 1000), style: .time)")
            } else if rule.exit?.openRequest != nil {
                Text("Waiting for approval")
            } else {
                switch way.how {
                case .tag:
                    Button("Scan NFC tag") {
                        reader.scan { tag in
                            guard let tag else { message = "No tag read."; return }
                            run("Tag refused or limit reached.") { try await phone.useExit(rule.id, tag: tag) }
                        }
                    }
                case .approval:
                    Button("Ask for approval") {
                        run("Couldn’t request approval.") { try await phone.useExit(rule.id, approval: true) }
                    }
                case .ask(let wait):
                    Button(wait == 0 ? "Use a pass" : "Start \(wait) minute wait") {
                        run("No uses available. Check the rule and sync status.") { try await phone.useExit(rule.id) }
                    }
                case .earn:
                    Text("Only activity reported to the account counts here.")
                    Button("Claim earned time") {
                        run("Time hasn’t been earned here.") { try await phone.useExit(rule.id) }
                    }
                }
            }
        }
        if block.repeating != nil && block.linked != true {
            let pending = rule.retiringAt != nil || rule.retiringPendingSync
            if let date = rule.retiringAt {
                Text("Retires \(Date(timeIntervalSince1970: Double(date) / 1000).formatted())")
            }
            Button(pending ? "Keep rule" : "Retire after 24 hours") {
                run("Couldn’t change retirement.") { try await phone.retirement(rule.id, cancel: pending) }
            }.underline()
        }
    }

    @ViewBuilder private var account: some View {
        title("Your account")
        if case let .waiting(_, url, code, _, expires) = snapshot?.link {
            Text("Only continue if the browser shows this same code.")
            Text(code ?? "").font(.brand(34, bold: true)).privacySensitive()
            if let destination = URL(string: url), destination.scheme == "https", destination.host == "accounts.killjoy.day" {
                Link("Continue in browser", destination: destination).buttonStyle(Primary())
            }
            Text("Expires \(Date(timeIntervalSince1970: Double(expires) / 1000), style: .time)")
            Button("Cancel") {
                run("Couldn’t cancel sign-in.") { try await phone.cancelLink() }
            }
        } else {
            if case .failed = snapshot?.link { Text("Sign-in didn’t finish. Try a fresh link.") }
            Text("Sync encrypted rules with other devices. Screen Time limits and selections stay on this iPhone.")
            ForEach([false, true], id: \.self) { create in
                Button(create ? "Create account" : "Sign in") {
                    run("Couldn’t start sign-in. Check your connection.") { try await phone.link(create: create) }
                }.buttonStyle(Primary()).disabled(snapshot == nil || occupied)
            }
        }
    }

    @ViewBuilder private var devices: some View {
        title("Account access")
        AccountActions(phone: phone, requests: snapshot?.requests) { await refresh() }
        if let clients = snapshot?.clients {
            ForEach(clients.filter { $0.valid }, id: \.id) { client in
                VStack(alignment: .leading) {
                    Fact(client.kind.capitalized, client.name)
                    if let access = client.access { Text(access).foregroundStyle(Color.soft) }
                    if let expiry = client.expiresAt {
                        Text("Expires \(Date(timeIntervalSince1970: Double(expiry) / 1000), style: .date)")
                    }
                    if client.canRemove && !client.thisDevice {
                        Button("Remove access", role: .destructive) { removing = client }
                    }
                }
            }
        } else { Text("Couldn’t read account access.") }
        Text("Other rules").font(.brand(24, bold: true))
            .alert("Remove access?", isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
                   presenting: removing) { client in
                Button("Remove", role: .destructive) {
                    run("Couldn’t remove access.") { try await phone.remove(client) }
                }
                Button("Cancel", role: .cancel) {}
            } message: { client in Text("\(client.name) will lose access to this account.") }
        Text("Link a supported schedule to apps you pick here. Usage from this iPhone stays separate.")
        ForEach(snapshot?.otherRules ?? [], id: \.id) { rule in
            VStack(alignment: .leading) {
                Fact(rule.draft.name, rule.unreadable ? "Unsupported" : rule.lifted ? "Temporarily open" : rule.inForce ? "In force" : "Inactive")
                if let link = snapshot?.links.first(where: { $0.ruleId == rule.id }) {
                    Button("Link to this iPhone") {
                        binding = link
                        selection = FamilyActivitySelection()
                        go(.bind)
                    }.disabled(available == 0)
                }
                if let progress = rule.progress, progress.limit > 0 {
                    ProgressView(value: min(progress.value, progress.limit), total: progress.limit)
                }
                ForEach(rule.contributions, id: \.deviceId) { part in
                    Fact(part.deviceName, Duration.seconds(Int(part.seconds)).formatted(.units(allowed: [.hours, .minutes, .seconds])))
                }
            }
        }
    }

    @ViewBuilder private var bind: some View {
        title("Link schedule")
        permission
        if let link = binding, let rule = snapshot?.otherRules.first(where: { $0.id == link.ruleId }) {
            let schedule = RepeatWindow(start: Int(link.schedule.start), end: Int(link.schedule.end),
                                        days: link.schedule.days, zone: link.zone)
            Text(rule.draft.name).font(.brand(24, bold: true))
            Text(String(format: "%02d:%02d – %02d:%02d · %@", schedule.start / 60, schedule.start % 60,
                        schedule.end / 60, schedule.end % 60, schedule.zone))
            Text(schedule.days.isEmpty ? "Every day" : schedule.days.map { Calendar.current.shortWeekdaySymbols[Int($0) % 7] }.joined(separator: ", "))
            Text("This selection follows the schedule in the displayed time zone until the account rule retires. Other allows do not override this shield. Reopen Killjoy to pick up changes.")
            DisclosureGroup("Account rule") { Text(rule.json).font(.caption.monospaced()) }
            Button("Choose apps, categories and sites") { choosingGoal = false; draft = selection; picker = true }.disabled(!approved)
            Button("Link \(selection.count) selected") {
                run("Couldn’t link this schedule. Check status and try again.") {
                    try await phone.schedule(selection: selection, windows: [DateInterval(start: Date(), duration: 86400)],
                                             allowance: nil, repeating: schedule, exit: nil, linked: link)
                    selection = FamilyActivitySelection()
                    go(.status)
                }
            }.buttonStyle(Primary()).disabled(!approved || !selection.valid)
        } else { Text("This schedule is no longer available.") }
    }

    @ViewBuilder private var usage: some View {
        title("Screen Time")
        if snapshot?.status.account != nil {
            Text("Account today · excludes this iPhone").task { totals = try? await phone.accountUsage() }
            if let totals {
                ForEach(totals.devices, id: \.deviceId) { item in
                    Fact(item.deviceName, Duration.seconds(Int(item.seconds)).formatted(.units(allowed: [.hours, .minutes])))
                }
                DisclosureGroup("Apps and sites") {
                    ForEach(totals.apps, id: \.app) { item in
                        Fact(item.service ?? item.app, Duration.seconds(Int(item.seconds)).formatted(.units(allowed: [.hours, .minutes])))
                    }
                }
            }
        }
        Text("Last seven days · stays on this iPhone")
        if approved, let first = Calendar.current.date(byAdding: .day, value: -6, to: Calendar.current.startOfDay(for: Date())) {
            DeviceActivityReport(.init("Week"), filter: DeviceActivityFilter(
                segment: .daily(during: DateInterval(start: first, end: Date()))))
                .frame(height: 400)
        }
    }

    private func phaseLabel(_ phase: SelectionPhase) -> String {
        switch phase {
        case .active: return approved ? "Block due" : "Block due · access missing"
        case .upcoming: return "Scheduled"
        case .ended: return "Finished"
        case .uncertain: return "Clock uncertain · keeping the block"
        }
    }

    @ViewBuilder private var diagnostics: some View {
        title("Diagnostics")
        Text("Create a short report on this iPhone. It leaves out app choices, times, codes and account details. Nothing is sent automatically.")
        Toggle("Show a report", isOn: $showReport)
        if showReport, let snapshot {
            let report = Diagnostics(approved: approved, monitored: snapshot.monitored,
                                     connected: snapshot.status.account?.connected == true,
                                     pending: snapshot.status.outbox > 0).text
            Text(report).textSelection(.enabled)
            ShareLink(item: report) { Text("Share report").underline() }
        }
    }
}
