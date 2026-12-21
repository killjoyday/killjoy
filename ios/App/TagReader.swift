import CoreNFC
import Foundation

// Only the app can scan. A tag identifier adds friction and is not a secret.
final class TagReader: NSObject, NFCTagReaderSessionDelegate {
    private var session: NFCTagReaderSession?
    private var completion: ((String?) -> Void)?

    func scan(_ result: @escaping (String?) -> Void) {
        guard NFCReaderSession.readingAvailable, session == nil,
              let reader = NFCTagReaderSession(pollingOption: [.iso14443, .iso15693], delegate: self, queue: .main)
        else { result(nil); return }
        completion = result
        session = reader
        reader.alertMessage = "Hold this iPhone near one NFC tag."
        reader.begin()
    }

    func tagReaderSessionDidBecomeActive(_ session: NFCTagReaderSession) {}

    func tagReaderSession(_ session: NFCTagReaderSession, didInvalidateWithError error: Error) {
        guard session === self.session else { return }
        self.session = nil
        let callback = completion
        completion = nil
        callback?(nil)
    }

    func tagReaderSession(_ session: NFCTagReaderSession, didDetect tags: [NFCTag]) {
        guard session === self.session, tags.count == 1, let tag = tags.first else {
            session.restartPolling()
            return
        }
        let id: Data
        switch tag {
        case .miFare(let item): id = item.identifier
        case .iso15693(let item): id = item.identifier
        default:
            session.invalidate(errorMessage: "Use a MIFARE or ISO 15693 tag.")
            return
        }
        let callback = completion
        completion = nil
        session.invalidate()
        callback?(id.isEmpty ? nil : id.map { String(format: "%02x", $0) }.joined())
    }
}
