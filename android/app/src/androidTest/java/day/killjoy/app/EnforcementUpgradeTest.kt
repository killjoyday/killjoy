package day.killjoy.app

import android.app.UiAutomation
import android.content.Intent
import androidx.test.platform.app.InstrumentationRegistry
import day.killjoy.app.core.Killjoy
import day.killjoy.app.ui.BlockActivity
import day.killjoy.app.ui.blankDraft
import org.junit.Test

/** Runs in two processes, on either side of an in-place APK upgrade on a fresh CI emulator. */
class EnforcementUpgradeTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val target = "day.killjoy.miniviewer"

    @Test
    fun enforce() {
        val args = InstrumentationRegistry.getArguments()
        check(args.getString("phase") in listOf("seed", "upgrade"))
        val automation = instrumentation.getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES)
        fun launch() {
            automation.executeShellCommand("am start -W -n $target/.MiniViewerActivity")
                .use { android.os.ParcelFileDescriptor.AutoCloseInputStream(it).readBytes() }
        }
        if (args.getString("phase") == "seed") {
            launch()
            check(automation.rootInActiveWindow?.packageName == target) { "Control app did not open" }
            instrumentation.targetContext.startActivity(
                Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_HOME).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK),
            )
            Killjoy.device.addRule(
                blankDraft().copy(name = "Upgrade test", apps = listOf(target)),
                System.currentTimeMillis(),
            )
        }
        val monitor = instrumentation.addMonitor(BlockActivity::class.java.name, null, false)
        launch()
        check(instrumentation.waitForMonitorWithTimeout(monitor, 15000) != null) {
            "Killjoy did not open its block screen"
        }
    }
}
