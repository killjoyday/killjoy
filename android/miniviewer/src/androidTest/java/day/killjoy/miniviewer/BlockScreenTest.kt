package day.killjoy.miniviewer

import android.app.UiAutomation
import android.os.ParcelFileDescriptor
import android.os.SystemClock
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.Test

/** Instrument the control app so Android leaves Killjoy and its accessibility binding alone. */
class BlockScreenTest {
    private val automation = InstrumentationRegistry.getInstrumentation()
        .getUiAutomation(UiAutomation.FLAG_DONT_SUPPRESS_ACCESSIBILITY_SERVICES)

    private fun shell(command: String): String =
        ParcelFileDescriptor.AutoCloseInputStream(automation.executeShellCommand(command))
            .bufferedReader().use { it.readText() }

    private fun await(description: String, observe: () -> String, ready: (String) -> Boolean) {
        val deadline = SystemClock.elapsedRealtime() + 20_000
        var observation: String
        do {
            observation = observe()
            if (ready(observation)) return
            SystemClock.sleep(250)
        } while (SystemClock.elapsedRealtime() < deadline)
        error("Timed out waiting for $description. Last observation: $observation")
    }

    private fun foreground() = shell("dumpsys activity activities").lineSequence()
        .filter { "topResumedActivity" in it || "mResumedActivity" in it }
        .joinToString()

    @Test
    fun checkForeground() {
        val phase = InstrumentationRegistry.getArguments().getString("phase")
        check(phase in listOf("control", "seed", "upgrade"))
        if (phase != "control") {
            shell("am start -W -n day.killjoy/day.killjoy.app.ui.MainActivity")
            await("Killjoy to start its services", {
                shell("dumpsys activity services day.killjoy").lineSequence()
                    .filter { "ServiceRecord{" in it }.joinToString()
            }) { "KilljoyAccessibilityService" in it && "KilljoyService" in it }
            check("BlockActivity" !in foreground()) { "Block screen was already visible" }
        }
        val launch = shell("am start -W -n day.killjoy.miniviewer/.MiniViewerActivity")
        check("Status: ok" in launch) { launch }
        val expected = if (phase == "control") "MiniViewerActivity" else "BlockActivity"
        val owner = if (phase == "control") "day.killjoy.miniviewer/" else "day.killjoy/"
        await("$expected during $phase", ::foreground) { owner in it && expected in it }
    }
}
