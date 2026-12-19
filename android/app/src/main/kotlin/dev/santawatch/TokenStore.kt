package dev.santawatch

import android.annotation.SuppressLint
import android.content.Context
import android.content.SharedPreferences
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

class TokenStoreException(message: String, cause: Throwable? = null) : Exception(message, cause)

internal class TokenStore(context: Context) {
    private val preferences = context.getSharedPreferences(PREFERENCES_NAME, Context.MODE_PRIVATE)

    fun load(): Result<String> = try {
        Result.success(loadOrMigrate())
    } catch (e: TokenStoreException) {
        Result.failure(e)
    } catch (e: GeneralSecurityException) {
        Result.failure(TokenStoreException(READ_ERROR, e))
    } catch (e: IOException) {
        Result.failure(TokenStoreException(READ_ERROR, e))
    } catch (e: IllegalArgumentException) {
        Result.failure(TokenStoreException(READ_ERROR, e))
    }

    @Throws(TokenStoreException::class)
    fun save(token: String) {
        if (token.isEmpty()) {
            updateAndCommit {
                remove(ENCRYPTED_TOKEN)
                remove(LEGACY_TOKEN)
            }
            return
        }

        val encrypted = try {
            encrypt(token)
        } catch (e: GeneralSecurityException) {
            throw TokenStoreException(WRITE_ERROR, e)
        } catch (e: IOException) {
            throw TokenStoreException(WRITE_ERROR, e)
        }
        updateAndCommit {
            putString(ENCRYPTED_TOKEN, encrypted)
            remove(LEGACY_TOKEN)
        }
    }

    @SuppressLint("UseKtx")
    private fun updateAndCommit(update: SharedPreferences.Editor.() -> Unit) {
        val editor = preferences.edit()
        editor.update()
        if (!editor.commit()) throw TokenStoreException(WRITE_ERROR)
    }

    private fun loadOrMigrate(): String {
        val encrypted = preferences.getString(ENCRYPTED_TOKEN, null)
        if (encrypted != null) return decrypt(encrypted)

        val legacy = preferences.getString(LEGACY_TOKEN, null) ?: return ""
        save(legacy)
        return legacy
    }

    private fun encrypt(value: String): String {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateKey())
        val ciphertext = cipher.doFinal(value.toByteArray(Charsets.UTF_8))
        return listOf(
            FORMAT_VERSION,
            Base64.encodeToString(cipher.iv, Base64.NO_WRAP),
            Base64.encodeToString(ciphertext, Base64.NO_WRAP),
        ).joinToString(":")
    }

    private fun decrypt(value: String): String {
        val parts = value.split(':')
        if (parts.size != 3 || parts[0] != FORMAT_VERSION) {
            throw TokenStoreException(READ_ERROR)
        }
        val iv = Base64.decode(parts[1], Base64.NO_WRAP)
        val ciphertext = Base64.decode(parts[2], Base64.NO_WRAP)
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateKey(), GCMParameterSpec(TAG_BITS, iv))
        return String(cipher.doFinal(ciphertext), Charsets.UTF_8)
    }

    private fun getOrCreateKey(): SecretKey {
        val keyStore = KeyStore.getInstance(ANDROID_KEY_STORE)
        keyStore.load(null)
        (keyStore.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }

        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEY_STORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true)
                .build(),
        )
        return generator.generateKey()
    }

    private companion object {
        const val PREFERENCES_NAME = "santa"
        const val LEGACY_TOKEN = "token"
        const val ENCRYPTED_TOKEN = "token_encrypted"
        const val KEY_ALIAS = "santa-app-token"
        const val ANDROID_KEY_STORE = "AndroidKeyStore"
        const val TRANSFORMATION = "AES/GCM/NoPadding"
        const val FORMAT_VERSION = "v1"
        const val TAG_BITS = 128
        const val READ_ERROR = "Saved token could not be read securely. Enter it again."
        const val WRITE_ERROR = "Token could not be saved securely."
    }
}
