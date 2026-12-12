import DeviceActivity
import FamilyControls
import ManagedSettings
import SwiftUI

@main
struct KilljoyApp: App {
    var body: some Scene { WindowGroup { Home() } }
}

private enum Page { case welcome, pairing, rule, status, diagnostics }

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
    @State private var selection = FamilyActivitySelection()
    @State private var draft = FamilyActivitySelection()
    @State private var start = Date().addingTimeInterval(300)
    @State private var minutes = 30
    @State private var showReport = false

    private var block: Block? { snapshot?.block }
    private var occupied: Bool { block.map { $0.phase != .ended } ?? false }
    private var pairingPending: Bool {
        if case .waiting = snapshot?.pairing { return true }
        return false
    }
    private var end: Date { start.addingTimeInterval(Double(minutes) * 60) }
    private var selected: Int { selection.applicationTokens.count }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                HStack {
                    Image("Stamp").resizable().frame(width: 35, height: 35).accessibilityHidden(true)
                    Text("killjoy").font(.brand(31, bold: true)).tracking(-1.1)
                    Spacer()
                    if busy { ProgressView() }
                    if page != .welcome && page != .status && !(page == .pairing && pairingPending) {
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
                }
            }.padding(24).disabled(busy)
        }
        .background(Color.page.ignoresSafeArea())
        .foregroundStyle(Color.ink).tint(Color.ink).font(.brand(18))
        .familyActivityPicker(isPresented: $picker, selection: $draft)
        .onChange(of: picker) { _, showing in
            if !showing {
                if draft.categoryTokens.isEmpty && draft.webDomainTokens.isEmpty && draft.applicationTokens.count <= 50 {
                    selection = draft
                    message = nil
                } else {
                    message = "Choose up to 50 individual apps. Categories and websites aren’t supported."
                }
            }
        }
        .task {
            if started { page = .status }
            await refresh()
            if occupied { started = true; page = .status }
            if case .waiting = snapshot?.pairing { page = .pairing }
        }
        .task(id: scene) {
            guard scene == .active else { return }
            while !Task.isCancelled {
                if !busy { await refresh() }
                try? await Task.sleep(for: .seconds(page == .pairing ? 2 : 10))
            }
        }
        .onReceive(NotificationCenter.default.publisher(for: .rulesChanged)) { _ in
            if !busy && scene == .active { Task { await refresh() } }
        }
    }

    private func go(_ next: Page) {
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
            Text("Choose the apps and set a time. They stay blocked until the rule ends, even if you go offline.")
            Fact("App choices", "Only on this iPhone")
            Fact("Usage reports", "None")
            Text("Already use Killjoy? Pair first. A local block has to finish before you can join an account.")
                .foregroundStyle(Color.soft)
            Button("Set my first rule") { go(.rule) }.buttonStyle(Primary())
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

    private var rule: some View {
        Group {
            title("Block apps")
            permission
            Button {
                draft = selection
                picker = true
            } label: {
                Fact("Apps", selected == 0 ? "Choose apps ›" : "\(selected) selected ›")
            }.disabled(!approved)
            DatePicker("Starts", selection: $start, in: Date()..., displayedComponents: [.date, .hourAndMinute])
            Stepper("For \(minutes) minutes", value: $minutes, in: 15...180, step: 15)
            Fact("Ends", end.formatted(date: .abbreviated, time: .shortened))
            Text("This runs once on this iPhone. You can’t shorten it in Killjoy. Screen Time may apply changes when you next use the phone.")
                .foregroundStyle(Color.soft)
            Button("Schedule block") {
                let from = Calendar.current.dateInterval(of: .minute, for: start)?.start ?? start
                let until = from.addingTimeInterval(Double(minutes) * 60)
                run("Couldn’t finish setup. Check status before trying again.") {
                    try await phone.schedule(apps: selection.applicationTokens, start: from, end: until)
                    started = true
                    selection = FamilyActivitySelection()
                    go(.status)
                }
            }.buttonStyle(Primary()).disabled(!approved || selected == 0 || occupied || snapshot == nil || start < Date())
        }
    }

    @ViewBuilder private var status: some View {
        title("This iPhone")
        if let block {
            let active = block.phase == .active
            Text(phaseLabel(block.phase)).font(.brand(22, bold: true)).padding(.horizontal, 6)
                .foregroundStyle(active ? Color.night : Color.ink)
                .background(active ? Color.sun : Color.clear)
            Fact("Apps", "\(block.apps.count) selected")
            Fact("Starts", block.start.formatted(date: .abbreviated, time: .shortened))
            Fact("Ends", block.end.formatted(date: .abbreviated, time: .shortened))
            if block.ruleID == nil { Text("The block is local. Killjoy couldn’t confirm it was saved to the rule list.") }
            if occupied && snapshot?.monitored != true {
                Text("Monitoring is missing. Changes may only apply while Killjoy is open.").foregroundStyle(Color.stop)
                Button("Restore monitoring") {
                    run("Couldn’t restore monitoring. Check Screen Time access.") { try await phone.restoreMonitor() }
                }.underline().disabled(!approved)
            }
        } else if snapshot != nil {
            Text("No block scheduled here.")
        }
        Fact("Screen Time", approved ? "Approved" : "Unavailable")
        Fact("Sync", snapshot?.sync ?? "Checking…")
        if let snapshot, snapshot.status.outbox > 0 { Fact("Waiting to sync", String(snapshot.status.outbox)) }
        if let count = snapshot?.otherRules, count > 0 { Fact("Other rules", String(count)) }
        Text("Only apps picked on this iPhone can be shielded here. Other rules and shared usage limits aren’t enforced on iPhone.")
            .foregroundStyle(Color.soft)
        if occupied && !approved { permission }
        if !started { Button("Back to setup") { go(.welcome) }.underline() }
        if !occupied {
            Button("Set a rule") {
                start = Date().addingTimeInterval(300)
                go(.rule)
            }.buttonStyle(Primary())
            if snapshot?.status.account == nil || snapshot?.status.removed == true {
                Button("Pair with another device") { go(.pairing) }.underline()
            }
        }
        Button("Diagnostics") { go(.diagnostics) }.underline()
    }

    private func phaseLabel(_ phase: SelectionPhase) -> String {
        switch phase {
        case .active: return approved ? "Block in force" : "Block due · access missing"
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
