import SwiftUI

enum Way: String, CaseIterable {
    case none = "No exceptions", pass = "Pass", wait = "Ask and wait", tag = "NFC tag", approval = "Approval"
}

struct WayOptions {
    var way = Way.none
    var minutes = 10
    var wait = 10
    var uses = 1
    var tag: String?
    var approver = ""

    func draft(clients: [DeviceInfoView]) -> DraftExit? {
        let how: ExitHow
        switch way {
        case .none: return nil
        case .pass: how = .ask(waitMinutes: 0)
        case .wait: how = .ask(waitMinutes: UInt32(wait))
        case .tag:
            guard let tag else { return nil }
            how = .tag(id: tag)
        case .approval:
            guard let client = clients.first(where: { $0.id == approver && $0.valid }) else { return nil }
            let target: ApproverView = client.kind == "device" ? .person(personId: client.personId) : .client(clientId: client.id)
            how = .approval(approver: target, condition: nil)
        }
        return DraftExit(how: how, opensMinutes: UInt32(minutes), cap: ExitCap(count: UInt32(uses), per: .day))
    }
}

struct WaysEditor: View {
    @Binding var options: WayOptions
    let clients: [DeviceInfoView]
    let scan: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            Picker("Way through", selection: $options.way) {
                ForEach(Way.allCases, id: \.self) { way in Text(way.rawValue).tag(way) }
            }.pickerStyle(.menu)
            if options.way == .tag {
                Button(options.tag == nil ? "Scan NFC tag" : "Replace scanned tag", action: scan).underline()
                Text("The tag ID is included in your encrypted rule. Use a tag with a stable ID.")
            }
            if options.way == .approval {
                Picker("Approver", selection: $options.approver) {
                    Text("Choose an approver").tag("")
                    ForEach(clients, id: \.id) { client in
                        Text(client.kind == "device" ? "Owner of " + client.name : client.name).tag(client.id)
                    }
                }
                if clients.isEmpty { Text("Add another person, app or agent to your account first.") }
            }
            if options.way == .wait {
                Stepper("Wait \(options.wait) minutes", value: $options.wait, in: 5...120, step: 5)
            }
            if options.way != .none {
                Stepper("Open for \(options.minutes) minutes", value: $options.minutes, in: 5...60, step: 5)
                Stepper("Uses per rule per day · \(options.uses)", value: $options.uses, in: 1...10)
                Text("Reopen Killjoy after a wait or approval. Other blocks still apply.")
            }
        }
    }
}
