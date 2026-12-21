import Foundation

enum Frequency: String, CaseIterable {
    case once = "Once", daily = "Daily", weekdays = "Weekdays"

    func windows(start: Date, minutes: Int, days: Int, dailyLimit: Bool,
                 calendar: Calendar = .current) throws -> [DateInterval] {
        guard (1...14).contains(days) else { throw LocalStore.Failure.occupied }
        let first = calendar.dateInterval(of: .minute, for: start)?.start ?? start
        var result: [DateInterval] = []
        for offset in 0..<(self == .once ? 1 : days) {
            guard let date = calendar.date(byAdding: .day, value: offset, to: first),
                  let day = calendar.dateInterval(of: .day, for: date)
            else { throw LocalStore.Failure.unavailable }
            if self == .weekdays && !(2...6).contains(calendar.component(.weekday, from: date)) { continue }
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
