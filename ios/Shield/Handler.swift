import ManagedSettings
import ManagedSettingsUI
import UIKit

final class Handler: ShieldConfigurationDataSource {
    override func configuration(shielding application: Application) -> ShieldConfiguration {
        shield()
    }

    override func configuration(shielding application: Application, in category: ActivityCategory) -> ShieldConfiguration {
        shield()
    }

    override func configuration(shielding webDomain: WebDomain) -> ShieldConfiguration {
        shield()
    }

    override func configuration(shielding webDomain: WebDomain, in category: ActivityCategory) -> ShieldConfiguration {
        shield()
    }

    private func shield() -> ShieldConfiguration {
        let ink = UIColor(red: 23/255, green: 16/255, blue: 43/255, alpha: 1)
        let page = UIColor(red: 243/255, green: 234/255, blue: 211/255, alpha: 1)
        return ShieldConfiguration(
            backgroundBlurStyle: nil, backgroundColor: page, icon: nil,
            title: .init(text: "Blocked by Killjoy.", color: ink),
            subtitle: .init(text: "You set this rule in Killjoy. Open Killjoy to see when it ends.", color: ink),
            primaryButtonLabel: .init(text: "Close", color: page),
            primaryButtonBackgroundColor: ink, secondaryButtonLabel: nil
        )
    }
}
