package day.killjoy.app

import day.killjoy.app.core.Killjoy
import day.killjoy.app.ui.blankDraft
import org.junit.Test

/** Seed the previous APK before enabling the service. Never run inside Killjoy during enforcement. */
class EnforcementUpgradeTest {
    @Test
    fun seed() {
        val target = "day.killjoy.miniviewer"
        Killjoy.device.addRule(
            blankDraft().copy(name = "Upgrade test", apps = listOf(target)),
            System.currentTimeMillis(),
        )
        check(Killjoy.device.decide(target, null, System.currentTimeMillis()).isNotEmpty())
    }
}
