// Disposable runner-only app. Never activate, hide or quit a user's apps.
import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let window = NSWindow(contentRect: NSRect(x: 80, y: 80, width: 260, height: 120),
                      styleMask: [.titled], backing: .buffered, defer: false)
window.title = "Killjoy test"
let dir = URL(fileURLWithPath: CommandLine.arguments[1])
func show() {
    app.unhide(nil)
    window.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)
}
DispatchQueue.main.async { show() }
_ = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
    let request = dir.appendingPathComponent("show")
    if FileManager.default.fileExists(atPath: request.path) {
        try? FileManager.default.removeItem(at: request)
        show()
    }
    let state = app.isHidden ? "hidden" : (app.isActive ? "active" : "background")
    try? state.write(to: dir.appendingPathComponent("state"), atomically: true, encoding: .utf8)
}
app.run()
