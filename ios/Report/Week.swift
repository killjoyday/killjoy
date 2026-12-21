import DeviceActivity
import SwiftUI

@main
struct UsageReport: DeviceActivityReportExtension {
    var body: some DeviceActivityReportScene {
        Week { days in
            VStack(alignment: .leading, spacing: 14) {
                if days.isEmpty { Text("No Screen Time data available.") }
                ForEach(days, id: \.date) { day in
                    HStack {
                        Text(day.date, format: .dateTime.weekday(.abbreviated)).frame(width: 45, alignment: .leading)
                        ProgressView(value: day.seconds, total: max(1, days.map(\.seconds).max() ?? 0))
                        Text(Duration.seconds(day.seconds).formatted(.units(allowed: [.hours, .minutes])))
                            .monospacedDigit()
                    }
                }
            }
        }
    }
}

struct Day {
    let date: Date
    let seconds: TimeInterval
}

struct Week<Content: View>: DeviceActivityReportScene {
    let context = DeviceActivityReport.Context("Week")
    let content: ([Day]) -> Content

    func makeConfiguration(representing data: DeviceActivityResults<DeviceActivityData>) async -> [Day] {
        var totals: [Date: TimeInterval] = [:]
        for await item in data {
            for await segment in item.activitySegments {
                totals[segment.dateInterval.start, default: 0] += segment.totalActivityDuration
            }
        }
        return totals.map { Day(date: $0.key, seconds: $0.value) }.sorted { $0.date < $1.date }
    }
}
