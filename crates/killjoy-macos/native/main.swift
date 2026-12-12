// A command-line companion to killjoyd. AppKit objects stay on the main thread.
import AppKit
import IOKit

func consoleSession() -> Bool {
    guard let session = CGSessionCopyCurrentDictionary() as? [String: Any] else { return false }
    return session[kCGSessionOnConsoleKey as String] as? Bool == true
        && (session[kCGSessionUserIDKey as String] as? NSNumber)?.uint32Value == getuid()
}

// Read elapsed time, never the input events themselves.
func idleMilliseconds() -> UInt64? {
    let service = IOServiceGetMatchingService(kIOMainPortDefault, IOServiceMatching("IOHIDSystem"))
    guard service != 0 else { return nil }
    defer { IOObjectRelease(service) }
    let value = IORegistryEntryCreateCFProperty(service, "HIDIdleTime" as CFString, kCFAllocatorDefault, 0)
    guard let nanos = value?.takeRetainedValue() as? NSNumber else { return nil }
    return nanos.uint64Value / 1_000_000
}

func emit(_ data: [String: Any]) {
    guard var bytes = try? JSONSerialization.data(withJSONObject: data) else { exit(1) }
    bytes.append(10)
    do { try FileHandle.standardOutput.write(contentsOf: bytes) } catch { exit(1) }
}

func sample() {
    var data = [String: Any]()
    if consoleSession() {
        if let idle = idleMilliseconds() { data["idle_ms"] = idle }
        if let app = NSWorkspace.shared.frontmostApplication,
           let id = app.bundleIdentifier, !id.isEmpty, app.processIdentifier > 0 {
            data["front"] = ["id": id, "pid": app.processIdentifier]
        }
    }
    emit(data)
}

func observe() -> Never {
    let center = NSWorkspace.shared.notificationCenter
    // Catch short trips away from a blocked app, even between heartbeats.
    for name in [NSWorkspace.didActivateApplicationNotification,
                 NSWorkspace.didHideApplicationNotification,
                 NSWorkspace.sessionDidResignActiveNotification,
                 NSWorkspace.sessionDidBecomeActiveNotification] {
        _ = center.addObserver(forName: name, object: nil, queue: .main) { _ in sample() }
    }
    sample()
    _ = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { _ in sample() }
    RunLoop.main.run()
    exit(1)
}

func hide(_ pid: pid_t, _ id: String) -> Never {
    guard consoleSession(), let app = NSWorkspace.shared.frontmostApplication,
          app.processIdentifier == pid, app.bundleIdentifier == id else { exit(3) }
    guard app.activationPolicy == .regular else { exit(2) }
    // AppKit can deliver the hide even when the immediate return is false.
    // Only the observed result counts for the receipt.
    _ = app.hide()
    let deadline = Date().addingTimeInterval(1)
    repeat {
        RunLoop.main.run(until: Date().addingTimeInterval(0.025))
        if app.isHidden || app.isTerminated { exit(0) }
    } while Date() < deadline
    exit(4)
}

let args = CommandLine.arguments
guard args.count >= 2 else { exit(64) }
switch args[1] {
case "observe": observe()
case "sample": sample()
case "hide":
    guard args.count == 4, let pid = pid_t(args[2]) else { exit(64) }
    hide(pid, args[3])
default:
    do { try manage(args[1]) } catch {
        fputs("Killjoy couldn’t change the login service. Check Login Items in System Settings.\n", stderr)
        exit(1)
    }
}
