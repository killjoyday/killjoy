import AppKit

private let label = "day.killjoy.killjoyd"
private let domain = "gui/\(getuid())"
private let job = "\(domain)/\(label)"
private let files = FileManager.default
private let agents = files.homeDirectoryForCurrentUser.appendingPathComponent("Library/LaunchAgents")
private let plist = agents.appendingPathComponent("\(label).plist")

private enum LoginError: Error { case unavailable }

private func launchctl(_ arguments: String...) throws -> String? {
    let command = Process()
    command.executableURL = URL(fileURLWithPath: "/bin/launchctl")
    command.arguments = arguments
    let pipe = Pipe()
    command.standardOutput = pipe
    command.standardError = FileHandle.nullDevice
    try command.run()
    let data = pipe.fileHandleForReading.readDataToEndOfFile()
    command.waitUntilExit()
    guard command.terminationStatus == 0 else { return nil }
    return String(decoding: data, as: UTF8.self)
}

private func confirm(_ installed: Bool, running: Bool) -> Bool {
    let app = NSApplication.shared
    app.setActivationPolicy(.accessory)
    app.activate(ignoringOtherApps: true)
    let alert = NSAlert()
    alert.messageText = installed
        ? (running ? "Killjoy is running" : "Killjoy isn’t running. Check Login Items.")
        : "Start Killjoy at login?"
    alert.informativeText = """
    Killjoy records which app is in front and when you’re idle. It can hide apps your rules block. Your work stays open.

    This continues when you close the window. You don’t need to grant Accessibility or Screen Recording access.
    """
    alert.addButton(withTitle: installed ? "Done" : "Start at login")
    alert.addButton(withTitle: installed ? "Open Login Items" : "Cancel")
    if alert.runModal() == .alertFirstButtonReturn { return true }
    if installed, let url = URL(string: "x-apple.systempreferences:com.apple.LoginItems-Settings.extension") {
        NSWorkspace.shared.open(url)
    }
    return false
}

func manage(_ action: String) throws {
    guard let executable = Bundle.main.executableURL else { throw LoginError.unavailable }
    let daemon = executable.deletingLastPathComponent().appendingPathComponent("killjoyd")
    let settings: [String: Any] = [
        "Label": label, "ProgramArguments": [daemon.path, "--dashboard-port", "0"], "RunAtLoad": true,
        "KeepAlive": true, "LimitLoadToSessionType": "Aqua", "Umask": 0o077,
        "ThrottleInterval": 10, "ExitTimeOut": 20
    ]
    if action == "agent-plist" {
        let data = try PropertyListSerialization.data(fromPropertyList: settings, format: .xml, options: 0)
        try FileHandle.standardOutput.write(contentsOf: data)
        return
    }
    let installed = files.fileExists(atPath: plist.path)
    let current = (NSDictionary(contentsOf: plist)?.isEqual(to: settings) == true)
    let info = try launchctl("print", job)
    let running = info?.contains("state = running") == true
    switch action {
    case "status":
        emit(["installed": installed, "loaded": info != nil, "running": running, "current": current])
    case "remove":
        if info != nil, try launchctl("bootout", job) == nil { throw LoginError.unavailable }
        if installed { try files.removeItem(at: plist) }
    case "permissions", "start":
        guard files.isExecutableFile(atPath: daemon.path), consoleSession(),
              !daemon.path.contains("/AppTranslocation/"), !daemon.path.hasPrefix("/Volumes/")
        else { throw LoginError.unavailable }
        if !installed || action == "permissions" {
            let accepted = confirm(installed, running: running)
            if installed { return }
            if !accepted { exit(3) }
        }
        if !current {
            try files.createDirectory(at: agents, withIntermediateDirectories: true)
            let data = try PropertyListSerialization.data(fromPropertyList: settings, format: .xml, options: 0)
            try data.write(to: plist, options: .atomic)
        }
        if info != nil && !current {
            guard try launchctl("bootout", job) != nil else { throw LoginError.unavailable }
        }
        if info == nil || !current {
            guard try launchctl("bootstrap", domain, plist.path) != nil else { throw LoginError.unavailable }
        } else if !running {
            guard try launchctl("kickstart", job) != nil else { throw LoginError.unavailable }
        }
    default: exit(64)
    }
}
