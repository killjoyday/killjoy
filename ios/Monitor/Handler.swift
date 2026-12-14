import DeviceActivity

final class Handler: DeviceActivityMonitor {
    override func intervalDidStart(for activity: DeviceActivityName) {
        super.intervalDidStart(for: activity)
        _ = try? LocalStore.reconcile(callback: activity)
    }

    override func intervalDidEnd(for activity: DeviceActivityName) {
        super.intervalDidEnd(for: activity)
        _ = try? LocalStore.reconcile(callback: activity)
    }
}
