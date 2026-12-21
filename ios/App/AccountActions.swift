import SwiftUI

struct AccountActions: View {
    let phone: Phone
    let requests: [UnlockRequestView]?
    let refresh: () async -> Void
    @State private var code = ""
    @State private var preview: PairingPreviewView?
    @State private var pending: UnlockRequestView?
    @State private var busy = false
    @State private var error: String?

    private var cleaned: String { code.lowercased().filter { !$0.isWhitespace } }

    private func run(_ action: @escaping () async throws -> Void) {
        busy = true
        error = nil
        Task {
            do { try await action() }
            catch { self.error = "Couldn’t complete that action. Check the code, connection and your account permissions." }
            await refresh()
            busy = false
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            if let error { Text(error).foregroundStyle(Color.stop) }
            if let requests {
                ForEach(requests, id: \.eventId) { request in
                    Fact(request.ruleName, "\(request.opensMinutes) min")
                    Text(request.requesterDeviceName ?? request.requesterDeviceId)
                    Text(request.targetSummary)
                    if let note = request.note { Text(note).italic() }
                    if request.canAnswer {
                        HStack {
                            Button("Review unlock") { pending = request }
                            Spacer()
                            Button("Decline") { run { try await phone.answer(request, grant: false) } }
                        }
                    }
                }
            } else { Text("Couldn’t check unlock requests.") }
            DisclosureGroup("Link a device, app or agent") {
                if let preview {
                    Text(preview.name).font(.headline)
                    if preview.kind == "device" {
                        Text("Only link a device you recognise. This grants full device access, including encrypted account data and shared rules.")
                        Button("Link device") {
                            run {
                                try await phone.admit(cleaned, preview: preview)
                                self.preview = nil
                                code = ""
                            }
                        }.buttonStyle(Primary())
                    } else {
                        GrantEditor(kind: preview.kind) { draft in
                            run {
                                try await phone.admit(cleaned, preview: preview, draft: draft)
                                self.preview = nil
                                code = ""
                            }
                        }
                    }
                    Button("Cancel") { self.preview = nil; code = "" }
                } else {
                    TextField("Pairing code", text: $code).textInputAutocapitalization(.never)
                        .autocorrectionDisabled().privacySensitive().padding(.vertical)
                    Button("Check code") {
                        let submitted = cleaned
                        run { preview = try await phone.inspect(submitted) }
                    }.disabled(cleaned.isEmpty)
                }
            }
        }
        .disabled(busy)
        .alert("Allow temporary access?", isPresented: Binding(get: { pending != nil },
                set: { if !$0 { pending = nil } }), presenting: pending) { request in
            Button("Allow") { run { try await phone.answer(request, grant: true) } }
            Button("Cancel", role: .cancel) {}
        } message: { request in
            Text("\(request.ruleName) · \(request.targetSummary) for \(request.opensMinutes) minutes")
        }
    }
}
