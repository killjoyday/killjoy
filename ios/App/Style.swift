import SwiftUI

extension Color {
    private static func pair(_ day: Int, _ night: Int) -> Color {
        Color(uiColor: UIColor { traits in
            let hex = traits.userInterfaceStyle == .dark ? night : day
            return UIColor(red: CGFloat(hex >> 16) / 255, green: CGFloat(hex >> 8 & 255) / 255,
                           blue: CGFloat(hex & 255) / 255, alpha: 1)
        })
    }
    static let page = pair(0xf3ead3, 0x17102b)
    static let ink = pair(0x17102b, 0xf3ead3)
    static let soft = pair(0x6f6650, 0xa79fc4)
    static let line = pair(0xd3c6a2, 0x3a2f5e)
    static let sun = pair(0xffd60a, 0xffd60a)
    static let night = pair(0x17102b, 0x17102b)
    static let stop = pair(0xc81e64, 0xff5c9d)
}

extension Font {
    static func brand(_ size: CGFloat, bold: Bool = false) -> Font {
        let axes: [NSNumber: NSNumber] = [0x77676874: bold ? 700 : 450, 0x77647468: bold ? 88 : 100]
        let descriptor = UIFontDescriptor(name: "BricolageGrotesque-96ptExtraBold", size: size)
            .addingAttributes([.init(rawValue: kCTFontVariationAttribute as String): axes])
        return Font(UIFontMetrics.default.scaledFont(for: UIFont(descriptor: descriptor, size: size)))
    }
}

struct Primary: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.brand(20, bold: true))
            .frame(maxWidth: .infinity, minHeight: 54)
            .foregroundStyle(Color.page).background(Color.ink, in: RoundedRectangle(cornerRadius: 9))
            .opacity(enabled ? (configuration.isPressed ? 0.7 : 1) : 0.4)
    }
}

struct Fact: View {
    let label: String
    let value: String
    init(_ label: String, _ value: String) { self.label = label; self.value = value }
    var body: some View {
        VStack(spacing: 12) {
            Color.line.frame(height: 1)
            HStack(alignment: .firstTextBaseline) {
                Text(label).foregroundStyle(Color.soft)
                Spacer()
                Text(value).multilineTextAlignment(.trailing)
            }
        }.accessibilityElement(children: .combine)
    }
}
