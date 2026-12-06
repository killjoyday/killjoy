package dev.mast.app.ui

import uniffi.mast_ffi.DeviceInfoView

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

    /** "Yours", or whose a client is, named as [groups] names them. */
    fun owner(me: String, client: DeviceInfoView, devices: List<DeviceInfoView>): String =
        if (client.personId == me) "Yours" else "${names(me, devices)[client.personId] ?: "Another person"}'s"
}
