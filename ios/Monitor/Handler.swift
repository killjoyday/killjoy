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

    override func eventDidReachThreshold(_ event: DeviceActivityEvent.Name, activity: DeviceActivityName) {
        super.eventDidReachThreshold(event, activity: activity)
        if event == Block.limit { _ = try? LocalStore.reconcile(callback: activity, reached: true) }
    }
}
