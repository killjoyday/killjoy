import SwiftUI

struct Inbox: View {
    let proposals: [ProposalView]?
    let phone: Phone
    let refresh: () async -> Void
    @State private var reviewing: ProposalView?
    @State private var busy = false
    @State private var failed = false

    private func decide(_ proposal: ProposalView, accept: Bool) {
        busy = true
        failed = false
        Task {
            do { try await phone.respond(proposal, accept: accept) }
            catch { failed = true }
            await refresh()
            busy = false
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if failed { Text("Couldn’t save your decision. Check permissions and try again.").foregroundStyle(Color.stop) }
            if let proposals {
                ForEach(proposals, id: \.eventId) { proposal in
                    DisclosureGroup(proposal.senderName ?? proposal.senderId) {
                        VStack(alignment: .leading, spacing: 14) {
                            Text(proposal.reason).italic()
                            if let rule = proposal.add { ruleDetails(rule, adding: true) }
                            if let rule = proposal.retireRule { ruleDetails(rule, adding: false) }
                            if proposal.retireId != nil && proposal.retireRule == nil {
                                Text("The rule to remove is unavailable.")
                            }
                            if let mapping = proposal.mapping {
                                Text(mappingDescription(mapping))
                                if let effect = proposal.mappingEffect {
                                    ForEach(effect.bringsUnder, id: \.id) { Text("Now covered by " + $0.name) }
                                    ForEach(effect.takesOutOf, id: \.id) { rule in
                                        Text("Leaves \(rule.name) after \(rule.delayMs / 1000) seconds")
                                    }
                                }
                            }
                            if let place = proposal.place {
                                Text((place.add ? "Add zone to " : "Remove zone from ") + place.name)
                                switch place.zone {
                                case let .wifi(ssid): Text("Wi-Fi · " + ssid)
                                case let .circle(lat, lon, radius): Text("\(lat), \(lon) · \(radius) m")
                                }
                            }
                            HStack {
                                Button("Accept") { reviewing = proposal }
                                    .disabled(proposal.retireId != nil && proposal.retireRule == nil)
                                Spacer()
                                Button("Decline") { decide(proposal, accept: false) }
                            }
                        }.padding(.vertical)
                    }
                }
                if proposals.isEmpty { Text("No open proposals.") }
            } else { Text("Couldn’t load proposals.") }
        }
        .privacySensitive().disabled(busy)
        .alert("Apply this proposal?", isPresented: Binding(get: { reviewing != nil },
               set: { if !$0 { reviewing = nil } }), presenting: reviewing) { proposal in
            Button("Apply") { decide(proposal, accept: true) }
            Button("Cancel", role: .cancel) {}
        } message: { proposal in
            Text("This uses your permissions to apply the changes from \(proposal.senderName ?? proposal.senderId) across your account. Removal delays still apply.")
        }
    }

    private func ruleDetails(_ rule: ProposedRule, adding: Bool) -> some View {
        VStack(alignment: .leading) {
            Text((adding ? "Add " : "Start removing ") + (rule.allow ? "allow · " : "block · ") + rule.name)
            let targets = rule.draft.apps + rule.draft.sites + rule.draft.categories
            if !targets.isEmpty {
                Text((rule.draft.everythingExcept ? "Everything except " : "") + targets.joined(separator: ", "))
            }
            Text("Removal delay · \(rule.retire.delayMs / 1000) seconds")
            if rule.retire.needsApproval { Text("Removal requires approval.") }
            if let date = rule.retire.notBefore {
                Text("Locked until \(Date(timeIntervalSince1970: Double(date) / 1000).formatted())")
            }
            DisclosureGroup("Full rule") {
                Text(rule.json).font(.caption.monospaced()).textSelection(.enabled)
            }
        }
    }

    private func mappingDescription(_ mapping: ProposedMapping) -> String {
        let member: String
        switch mapping.member {
        case let .app(value), let .domain(value), let .service(value): member = value
        case let .section(service, section): member = service + " / " + section
        }
        let label: String
        switch mapping.label {
        case let .category(value), let .service(value): label = value
        }
        return mapping.add ? "Count \(member) as \(label)" : "Stop counting \(member) as \(label)"
    }
}
