package day.killjoy.app.core

import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.security.KeyStore
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import uniffi.killjoy_ffi.SecretStoreCallback
import uniffi.killjoy_ffi.SecretStoreException

/**
 * Pure AES-GCM secret wrapper shared by [KeystoreSecretStore] and JVM unit tests.
 *
 * Wire format: `[version: 1 byte = 1][ivLen: 1 byte][iv][ciphertext + 16-byte GCM tag]`.
 * The secret's logical key name is bound as GCM AAD so ciphertext cannot be moved
 * from one key slot to another.
 */
internal object SecretCipher {
    private const val TRANSFORMATION = "AES/GCM/NoPadding"
    private const val VERSION: Byte = 1
    private const val GCM_TAG_BITS = 128

    fun encrypt(secretKey: SecretKey, keyName: String, plaintext: ByteArray): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, secretKey)
        cipher.updateAAD(keyName.toByteArray(Charsets.UTF_8))
        val iv = cipher.iv
        require(iv.isNotEmpty() && iv.size <= 255) { "unexpected GCM IV length ${iv.size}" }
        val ciphertext = cipher.doFinal(plaintext)
        val out = ByteArray(2 + iv.size + ciphertext.size)
        out[0] = VERSION
        out[1] = iv.size.toByte()
        System.arraycopy(iv, 0, out, 2, iv.size)
        System.arraycopy(ciphertext, 0, out, 2 + iv.size, ciphertext.size)
        return out
    }

    fun decrypt(secretKey: SecretKey, keyName: String, blob: ByteArray): ByteArray {
        require(blob.size >= 2) { "wrapped secret is truncated" }
        require(blob[0] == VERSION) { "unsupported wrapped secret version ${blob[0]}" }
        val ivLen = blob[1].toInt() and 0xFF
        require(ivLen > 0 && blob.size > 2 + ivLen) { "invalid wrapped secret IV length $ivLen" }
        val iv = blob.copyOfRange(2, 2 + ivLen)
        val ciphertext = blob.copyOfRange(2 + ivLen, blob.size)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, secretKey, GCMParameterSpec(GCM_TAG_BITS, iv))
        cipher.updateAAD(keyName.toByteArray(Charsets.UTF_8))
        return cipher.doFinal(ciphertext)
    }
}

/**
 * Key-value storage abstraction so [KeystoreSecretStore] can be tested on the JVM
 * without Android framework mocks.
 */
internal interface SecretBackingStore {
    fun getString(key: String): String?
    fun putString(key: String, value: String): Boolean
    fun remove(key: String): Boolean
}

private class SharedPrefsBackingStore(private val prefs: SharedPreferences) : SecretBackingStore {
    override fun getString(key: String): String? = prefs.getString(key, null)

    override fun putString(key: String, value: String): Boolean =
        prefs.edit().putString(key, value).commit()

    override fun remove(key: String): Boolean =
        prefs.edit().remove(key).commit()
}

/**
 * Android Keystore-backed [SecretStoreCallback].
 *
 * Wraps Killjoy's device identity key, account secret and stream private keys with an
 * AES-256-GCM key held inside `AndroidKeyStore`, storing only the authenticated
 * ciphertext blobs in private app preferences. On first launch after upgrading from
 * an install that kept secrets in SQLite, `killjoy-node` migrates the existing rows
 * into this store and deletes them from SQLite.
 */
class KeystoreSecretStore internal constructor(
    private val backing: SecretBackingStore,
    private val keyProvider: () -> SecretKey,
) : SecretStoreCallback {

    constructor(context: Context) : this(
        backing = SharedPrefsBackingStore(
            context.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE),
        ),
        keyProvider = ::loadOrCreateKeystoreKey,
    )

    private val lock = Any()

    override fun get(key: String): ByteArray? = synchronized(lock) {
        val encoded = backing.getString(key) ?: return null
        try {
            val blob = Base64.getDecoder().decode(encoded)
            SecretCipher.decrypt(keyProvider(), key, blob)
        } catch (e: Exception) {
            throw SecretStoreException.Failed("failed to unwrap secret '$key': ${e.message}")
        }
    }

    override fun set(key: String, value: ByteArray) = synchronized(lock) {
        try {
            val blob = SecretCipher.encrypt(keyProvider(), key, value)
            val encoded = Base64.getEncoder().encodeToString(blob)
            if (!backing.putString(key, encoded)) {
                throw SecretStoreException.Failed("failed to persist wrapped secret '$key'")
            }
        } catch (e: SecretStoreException) {
            throw e
        } catch (e: Exception) {
            throw SecretStoreException.Failed("failed to wrap secret '$key': ${e.message}")
        }
    }

    override fun delete(key: String) = synchronized(lock) {
        if (!backing.remove(key)) {
            throw SecretStoreException.Failed("failed to delete wrapped secret '$key'")
        }
    }

    companion object {
        private const val KEYSTORE_PROVIDER = "AndroidKeyStore"
        private const val KEY_ALIAS = "day.killjoy.app.secrets.v1"
        const val PREFS_NAME = "killjoy_keystore_secrets"

        private fun loadOrCreateKeystoreKey(): SecretKey {
            val keyStore = KeyStore.getInstance(KEYSTORE_PROVIDER).apply { load(null) }
            val existing = keyStore.getKey(KEY_ALIAS, null) as? SecretKey
            if (existing != null) return existing

            val spec = KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .build()

            val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, KEYSTORE_PROVIDER)
            generator.init(spec)
            return generator.generateKey()
        }
    }
}
