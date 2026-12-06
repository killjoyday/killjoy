package dev.mast.app.core

import java.security.SecureRandom
import org.json.JSONArray
import org.json.JSONObject

/**
 * Builds `core/rule` data for the rules the stand-in supports, in the shape
 * mast-model defines (docs/protocol.md). When the core is wired in, these are
 * the rules the rules screen will hand it.
 */
object RuleJson {
    fun block(app: String, owner: String): JSONObject =
        base("Blocked app", owner)
            .put("target", JSONObject().put("any", JSONArray().put(appMatcher(app))))
            .put("action", JSONArray().put(JSONObject().put("do", "block").put("close", true)))

    fun lockNow(from: Long, to: Long, allow: Collection<String>, owner: String): JSONObject {
        val allowed = JSONArray().apply { allow.forEach { put(appMatcher(it)) } }
        return base("Lock now", owner)
            .put("target", JSONObject().put("all_except", allowed))
            .put("when", JSONObject().put("between", JSONObject().put("from", from).put("to", to)))
            .put(
                "action",
                JSONArray().put(JSONObject().put("do", "lock_out").put("allow", allowed).put("screen_off", true)),
            )
    }

    fun dailyLimit(app: String, seconds: Long, owner: String): JSONObject {
        val aggregate = JSONObject()
            .put("source", "target_seconds")
            .put("window", "day")
            .put("scope", "local")
            .put("cmp", "at_least")
            .put("value", seconds.toDouble())
        return base("Daily limit", owner)
            .put("target", JSONObject().put("any", JSONArray().put(appMatcher(app))))
            .put("when", JSONObject().put("aggregate", aggregate))
            .put("action", JSONArray().put(JSONObject().put("do", "block")))
    }

    /** A random person id, `p_` and 26 base32 characters, as mast-model expects. */
    fun newPersonId(): String = "p_" + randomBase32()

    private fun base(name: String, owner: String): JSONObject =
        JSONObject()
            .put("id", "r_" + randomBase32())
            .put("kind", "block")
            .put("owner", owner)
            .put("subject", owner)
            .put("name", name)

    private fun appMatcher(app: String) = JSONObject().put("app", app)

    private val random = SecureRandom()
    private const val ALPHABET = "abcdefghijklmnopqrstuvwxyz234567"

    private fun randomBase32(): String = buildString { repeat(26) { append(ALPHABET[random.nextInt(32)]) } }
}
