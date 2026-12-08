package day.killjoy.app.core

import java.security.SecureRandom
import javax.crypto.SecretKey
import javax.crypto.spec.SecretKeySpec
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test
import uniffi.killjoy_ffi.SecretStoreException

class KeystoreSecretStoreTest {
    private class MemoryBackingStore : SecretBackingStore {
        val entries = mutableMapOf<String, String>()
        override fun getString(key: String): String? = entries[key]
        override fun putString(key: String, value: String): Boolean {
            entries[key] = value
            return true
        }
        override fun remove(key: String): Boolean {
            entries.remove(key)
            return true
        }
    }

    private fun testKey(): SecretKey {
        val bytes = ByteArray(32)
        SecureRandom().nextBytes(bytes)
        return SecretKeySpec(bytes, "AES")
    }

    @Test
    fun roundTripsAndDeletesWrappedSecrets() {
        val backing = MemoryBackingStore()
        val key = testKey()
        val store = KeystoreSecretStore(backing) { key }

        assertNull(store.get("identity_key"))

        val plaintext = byteArrayOf(1, 2, 3, 4, 5, 6, 7, 8)
        store.set("identity_key", plaintext)
        assertArrayEquals(plaintext, store.get("identity_key"))

        // Ciphertext stored in backing is not plaintext and changes on re-encryption (random IV).
        val firstBlob = backing.entries["identity_key"]!!
        store.set("identity_key", plaintext)
        val secondBlob = backing.entries["identity_key"]!!
        assertNotEquals(firstBlob, secondBlob)
        assertArrayEquals(plaintext, store.get("identity_key"))

        store.delete("identity_key")
        assertNull(store.get("identity_key"))
        assertEquals(0, backing.entries.size)
    }

    @Test
    fun rejectsSwappedKeyNameAndTamperedCiphertext() {
        val backing = MemoryBackingStore()
        val key = testKey()
        val store = KeystoreSecretStore(backing) { key }

        store.set("identity_key", "super-secret".toByteArray())
        val wrapped = backing.entries["identity_key"]!!

        // Copying the ciphertext under another key fails GCM AAD verification.
        backing.entries["account_secret"] = wrapped
        assertThrows(SecretStoreException.Failed::class.java) {
            store.get("account_secret")
        }

        // Flipping a byte in the ciphertext fails GCM tag verification.
        val corrupted = wrapped.dropLast(2) + if (wrapped.endsWith("AA")) "BB" else "AA"
        backing.entries["identity_key"] = corrupted
        assertThrows(SecretStoreException.Failed::class.java) {
            store.get("identity_key")
        }
    }
}
