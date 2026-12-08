package day.killjoy.app.ui

import day.killjoy.app.core.Killjoy
import uniffi.killjoy_ffi.DeviceInfoView

/** One person's devices on the account, with the heading they are listed under. */
data class PersonGroup(val personId: String, val you: Boolean, val heading: String, val devices: List<DeviceInfoView>)

/**
 * Whose device each is. Grants carry no names for people, so the person who
 * owns this phone is "you" and everyone else is told apart by order: the one
 * other person is "Another person", and when there are several they are
 * "Person 2", "Person 3" and so on, in the order the account lists them.
 */
object People {
    /** What to call each other person on the account, by person id. */
    fun names(me: String, devices: List<DeviceInfoView>): Map<String, String> {
        val others = devices.filter { it.valid && it.kind == "device" }.map { it.personId }.distinct().filter { it != me }
        return others.mapIndexed { index, person ->
            person to if (others.size == 1) "Another person" else "Person ${index + 2}"
        }.toMap()
    }

    /** The current devices grouped by person, yours first, each group in the account's order. */
    fun groups(me: String, devices: List<DeviceInfoView>): List<PersonGroup> {
        val byPerson = devices.filter { it.valid && it.kind == "device" }.groupBy { it.personId }
        val mine = byPerson[me]?.let { listOf(PersonGroup(me, true, "Your devices", it)) }.orEmpty()
        return mine + names(me, devices).map { (person, name) ->
            PersonGroup(person, false, "$name's devices", byPerson.getValue(person))
        }
    }

    /**
     * A person as a sentence names them: "you" for this phone's person (and
     * for null, which is how a rule says its owner or subject is you),
     * otherwise as [groups] names them. Someone with no current device,
     * such as a person whose only phone was removed, is "a person no longer
     * on the account", so they aren't mistaken for the one other person.
     */
    fun called(me: String, person: String?, devices: List<DeviceInfoView>): String {
        if (person == null || person == me) return "you"
        val name = names(me, devices)[person] ?: return "a person no longer on the account"
        return if (name == "Another person") "another person" else name
    }

    /** "Yours", or whose a client is, named as [groups] names them. */
    fun owner(me: String, client: DeviceInfoView, devices: List<DeviceInfoView>): String =
        if (client.personId == me) "Yours" else "${names(me, devices)[client.personId] ?: "Another person"}'s"
}

/** The people on the account as a screen names them, read with the rules it shows. */
class Names(private val me: String, private val devices: List<DeviceInfoView>) {
    /** "you", "another person", "Person 2". Without the account's devices to go by, anyone else is "another person". */
    fun of(person: String?): String = when {
        devices.isEmpty() && person != null && person != me -> "another person"
        else -> People.called(me, person, devices)
    }

    /** The same, to start a sentence with. */
    fun start(person: String?): String = of(person).replaceFirstChar(Char::uppercase)

    companion object {
        val nobody = Names("", emptyList())

        /** Reads the account's devices; a phone on its own, or one that can't read them, names nobody. */
        fun read(): Names = runCatching { Names(Killjoy.device.status().personId, Killjoy.device.devices()) }.getOrDefault(nobody)
    }
}
