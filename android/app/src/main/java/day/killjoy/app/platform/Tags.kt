package day.killjoy.app.platform

import android.app.Activity
import android.content.Context
import android.nfc.NfcAdapter
import android.os.Handler
import android.os.Looper

/**
 * Reads the ids of NFC tags, for rules that open when their tag is scanned.
 * Only the tag's own id is read, never anything written on it, so any tag
 * or card works as long as it gives the same id every time.
 */
object Tags {
    private const val EVERY_KIND = NfcAdapter.FLAG_READER_NFC_A or NfcAdapter.FLAG_READER_NFC_B or
        NfcAdapter.FLAG_READER_NFC_F or NfcAdapter.FLAG_READER_NFC_V or NfcAdapter.FLAG_READER_SKIP_NDEF_CHECK

    private val main = Handler(Looper.getMainLooper())

    /** Whether this phone can read tags at all. */
    fun available(context: Context): Boolean = NfcAdapter.getDefaultAdapter(context) != null

    /** Whether NFC is switched on in the phone's settings. */
    fun enabled(context: Context): Boolean = NfcAdapter.getDefaultAdapter(context)?.isEnabled == true

    /** Calls [onTag] on the main thread with the id of each tag held to the phone while [activity] is in front. */
    fun listen(activity: Activity, onTag: (String) -> Unit) {
        NfcAdapter.getDefaultAdapter(activity)?.enableReaderMode(
            activity,
            { tag ->
                val id = tag.id.joinToString("") { "%02x".format(it) }
                if (id.isNotEmpty()) main.post { onTag(id) }
            },
            EVERY_KIND,
            null,
        )
    }

    fun stop(activity: Activity) {
        NfcAdapter.getDefaultAdapter(activity)?.disableReaderMode(activity)
    }
}
