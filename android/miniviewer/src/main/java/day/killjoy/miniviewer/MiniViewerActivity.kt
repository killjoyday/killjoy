package day.killjoy.miniviewer

import android.app.Activity
import android.app.PictureInPictureParams
import android.graphics.Color
import android.os.Bundle
import android.util.Rational
import android.view.Gravity
import android.widget.TextView

/**
 * Shrinks into a mini viewer when it is left, both ways video apps do it:
 * Android does it itself on the way home (auto-enter), and the activity asks
 * for it when told the person is leaving.
 */
class MiniViewerActivity : Activity() {
    private val params = PictureInPictureParams.Builder()
        .setAspectRatio(Rational(16, 9))
        .setAutoEnterEnabled(true)
        .build()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(
            TextView(this).apply {
                text = "Mini viewer test"
                textSize = 24f
                gravity = Gravity.CENTER
                setTextColor(Color.WHITE)
                setBackgroundColor(Color.rgb(20, 60, 90))
            },
        )
        setPictureInPictureParams(params)
    }

    override fun onUserLeaveHint() {
        super.onUserLeaveHint()
        enterPictureInPictureMode(params)
    }
}
