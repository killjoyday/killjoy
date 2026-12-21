import Foundation

enum Frequency: String, CaseIterable {
    case once = "Once", daily = "Daily", weekdays = "Weekdays", custom = "Custom"

    func windows(start: Date, minutes: Int, days: Int, dailyLimit: Bool,
                 chosen: Set<UInt8> = [], calendar: Calendar = .current) throws -> [DateInterval] {
        guard (1...14).contains(days) else { throw LocalStore.Failure.occupied }
        let first = calendar.dateInterval(of: .minute, for: start)?.start ?? start
        var result: [DateInterval] = []
        for offset in 0..<(self == .once ? 1 : days) {
            guard let date = calendar.date(byAdding: .day, value: offset, to: first),
                  let day = calendar.dateInterval(of: .day, for: date)
            else { throw LocalStore.Failure.unavailable }
            let weekday = UInt8((calendar.component(.weekday, from: date) + 5) % 7 + 1)
            if self == .weekdays && weekday > 5 { continue }
            if self == .custom && !chosen.contains(weekday) { continue }
            let from = dailyLimit && offset > 0 ? day.start : date
            let end = dailyLimit ? day.end : from.addingTimeInterval(Double(minutes) * 60)
            guard end.timeIntervalSince(from) >= 900,
                  !dailyLimit || end.timeIntervalSince(from) > Double(minutes) * 60
            else { throw LocalStore.Failure.empty }
            result.append(DateInterval(start: from, end: end))
        }
        return result
    }
}
