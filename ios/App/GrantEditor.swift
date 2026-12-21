import SwiftUI

struct AccessDraft {
    var read: Set<String> = []
    var addBlock = false
    var delay = 24
    var addAllow = false
    var retire = false
    var days = 30

    func choice(now: Int64) -> GrantChoice {
        GrantChoice(read: read.sorted(), addBlock: addBlock,
                    blockMaxRetireMs: addBlock && delay >= 0 ? UInt64(delay) * 3_600_000 : nil,
                    addAllow: addAllow, retire: retire,
                    expiresAt: days == 0 ? nil : now + Int64(days) * 86_400_000)
    }
}

struct GrantEditor: View {
    let kind: String
    let submit: (AccessDraft) -> Void
    @State private var draft = AccessDraft()

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if kind == "agent" {
                Button("Read and propose") { draft = AccessDraft(read: ["summary", "rules"]) }
                Button("Coach") { draft = AccessDraft(read: ["summary", "rules"], addBlock: true) }
                Button("Detailed coach") { draft = AccessDraft(read: ["summary", "rules", "detail"], addBlock: true) }
            } else {
                Button("Send events only") { draft = AccessDraft() }
                Button("Read totals and send events") { draft = AccessDraft(read: ["summary"]) }
            }
            DisclosureGroup("Custom access") {
                ForEach(["summary", "rules", "detail", "state", "ext"], id: \.self) { key in
                    Toggle("Read " + ((try? dataWords(class: key)) ?? key), isOn: Binding(get: { draft.read.contains(key) }, set: { enabled in
                        if enabled { draft.read.insert(key) } else { draft.read.remove(key) }
                    }))
                }
                Toggle("Add blocks", isOn: $draft.addBlock)
                if draft.addBlock {
                    Picker("Maximum removal delay", selection: $draft.delay) {
                        Text("No delay").tag(0)
                        Text("One hour").tag(1)
                        Text("One day").tag(24)
                        Text("One week").tag(168)
                        Text("Any delay").tag(-1)
                    }
                }
                Toggle("Add allows", isOn: $draft.addAllow)
                Toggle("Start removing rules", isOn: $draft.retire)
            }
            Picker("Access expires", selection: $draft.days) {
                ForEach([1, 7, 30, 90], id: \.self) { Text("\($0) days").tag($0) }
                Text("Never").tag(0)
            }.pickerStyle(.menu)
            if let description = try? describeGrant(kind: kind, grant: draft.choice(now: Date().milliseconds)) {
                Text(description)
                Text(draft.days == 0 ? "Access never expires." : "Access expires in \(draft.days) days.")
                Button("Grant access") { submit(draft) }.buttonStyle(Primary())
            } else { Text("Choose a valid set of permissions.") }
        }
    }
}
