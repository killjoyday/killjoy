import ManagedSettings
import ManagedSettingsUI
import UIKit

final class Handler: ShieldConfigurationDataSource {
    override func configuration(shielding application: Application) -> ShieldConfiguration {
        let ink = UIColor(red: 23/255, green: 16/255, blue: 43/255, alpha: 1)
        let page = UIColor(red: 243/255, green: 234/255, blue: 211/255, alpha: 1)
        return ShieldConfiguration(
            backgroundBlurStyle: nil, backgroundColor: page, icon: nil,
            title: .init(text: "This app is blocked.", color: ink),
            subtitle: .init(text: "You set this rule in Killjoy. Open Killjoy to see when it ends.", color: ink),
            primaryButtonLabel: .init(text: "Close app", color: page),
            primaryButtonBackgroundColor: ink, secondaryButtonLabel: nil
        )
    }
}
