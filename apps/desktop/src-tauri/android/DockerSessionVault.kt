package com.ygvlive.lanvox

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.net.URI
import java.nio.ByteBuffer
import java.nio.charset.CodingErrorAction
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.ProviderException
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

// No record/key/ciphertext logging, Debug-like data classes or external paths.
internal class VaultFailure(val category: String) : Exception(category)

internal class DockerSessionVault(context: Context) {
    private val file = File(context.noBackupFilesDir, FILE_NAME)
    private val atomic = AtomicFile(file)

    companion object {
        private const val FILE_NAME = "docker-session-v1.vault"
        private const val KEY_ALIAS = "com.ygvlive.lanvox.docker-session.v1"
        private const val FILE_CAP = 2048
        private const val RECORD_CAP = 1024
        private const val SCHEMA = 2
        private const val MAX_EXPIRY = 9007199254740991L
        private val LOCK = Any()
        private val MAGIC = byteArrayOf(0x4c, 0x56, 0x53, 0x56)
        private val DOMAIN = "lanvox/docker-session/v1".toByteArray(Charsets.UTF_8)
    }

    fun read(): JSONObject? = synchronized(LOCK) {
        val blob = readBlob() ?: return@synchronized null
        try {
            val header = ByteBuffer.wrap(blob)
            if (header.remaining() < 4 + 4 + 2 + 12 + 16) fail("vault_corrupt")
            val magic = ByteArray(4); header.get(magic)
            val schema = header.int
            if (!magic.contentEquals(MAGIC) || schema !in 1..SCHEMA) fail("vault_corrupt")
            val urlLength = header.short.toInt() and 0xffff
            if (urlLength !in 1..256 || header.remaining() < urlLength + 12 + 16) fail("vault_corrupt")
            val urlBytes = ByteArray(urlLength); header.get(urlBytes)
            val serverUrl = decodeUtf8(urlBytes)
            val iv = ByteArray(12); header.get(iv)
            val ciphertext = ByteArray(header.remaining()); header.get(ciphertext)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, existingKey(), GCMParameterSpec(128, iv))
            cipher.updateAAD(aad(urlBytes, schema))
            val plaintext = cipher.doFinal(ciphertext)
            try {
                if (plaintext.size > RECORD_CAP) fail("vault_corrupt")
                val record = JSONObject(decodeUtf8(plaintext))
                validate(record, false, "vault_corrupt")
                if (integer(record.get("schema"), "vault_corrupt") != schema.toLong()) fail("vault_corrupt")
                if (record.getString("serverUrl") != serverUrl) fail("vault_corrupt")
                record
            } finally { plaintext.fill(0) }
        } catch (failure: VaultFailure) { throw failure }
        catch (_: AEADBadTagException) { fail("vault_corrupt") }
        catch (_: GeneralSecurityException) { fail("vault_key_unavailable") }
        catch (_: ProviderException) { fail("vault_key_unavailable") }
        catch (_: Exception) { fail("vault_corrupt") }
    }

    private fun readBlob(): ByteArray? {
        return try {
            atomic.openRead().use { input ->
                val out = ByteArrayOutputStream()
                val buffer = ByteArray(256)
                while (out.size() <= FILE_CAP) {
                    val count = input.read(buffer, 0, minOf(buffer.size, FILE_CAP + 1 - out.size()))
                    if (count < 0) break
                    if (count == 0) continue
                    out.write(buffer, 0, count)
                }
                if (out.size() > FILE_CAP) fail("vault_corrupt")
                out.toByteArray()
            }
        } catch (_: FileNotFoundException) {
            if (!file.exists() && !File(file.path + ".bak").exists()) return null
            fail("vault_io")
        } catch (_: IOException) { fail("vault_io") }
    }

    fun write(record: JSONObject) = synchronized(LOCK) {
        validate(record, true, "vault_invalid_record")
        val schema = integer(record.get("schema"), "vault_invalid_record").toInt()
        val plaintext = record.toString().toByteArray(Charsets.UTF_8)
        val blob = try {
            val url = record.getString("serverUrl").toByteArray(Charsets.UTF_8)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            // AndroidKeyStore supplies a fresh unpredictable IV for each write.
            cipher.init(Cipher.ENCRYPT_MODE, writeKey())
            val iv = cipher.iv
            if (iv.size != 12) fail("vault_key_unavailable")
            cipher.updateAAD(aad(url, schema))
            val ciphertext = cipher.doFinal(plaintext)
            ByteBuffer.allocate(4 + 4 + 2 + url.size + iv.size + ciphertext.size)
                .put(MAGIC).putInt(schema).putShort(url.size.toShort())
                .put(url).put(iv).put(ciphertext).array()
        } catch (failure: VaultFailure) { throw failure }
        catch (_: GeneralSecurityException) { fail("vault_key_unavailable") }
        catch (_: ProviderException) { fail("vault_key_unavailable") }
        finally { plaintext.fill(0) }
        if (blob.size > FILE_CAP) fail("vault_invalid_record")
        var stream: java.io.FileOutputStream? = null
        try {
            stream = atomic.startWrite()
            stream.write(blob)
            // Explicit sync also propagates failure; finishWrite retains the
            // platform atomic replacement / recovery behavior.
            stream.fd.sync()
            atomic.finishWrite(stream)
        } catch (_: Exception) {
            try { atomic.failWrite(stream) } catch (_: Exception) { }
            fail("vault_io")
        }
        // Some Android AtomicFile implementations only log replacement failure.
        // Verify the bounded committed bytes before acknowledging a save.
        try {
            if (readBlob()?.contentEquals(blob) != true) fail("vault_io")
        } catch (_: Exception) { fail("vault_io") }
    }

    fun delete() = synchronized(LOCK) {
        try {
            atomic.delete()
            if (file.exists() || File(file.path + ".bak").exists() || File(file.path + ".new").exists()) fail("vault_io")
        } catch (failure: VaultFailure) { throw failure }
        catch (_: Exception) { fail("vault_io") }
        try {
            val store = keyStore()
            if (store.containsAlias(KEY_ALIAS)) store.deleteEntry(KEY_ALIAS)
            if (store.containsAlias(KEY_ALIAS)) fail("vault_key_unavailable")
        } catch (failure: VaultFailure) { throw failure }
        catch (_: Exception) { fail("vault_key_unavailable") }
    }

    private fun keyStore(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

    private fun existingKey(): SecretKey {
        try {
            return keyStore().getKey(KEY_ALIAS, null) as? SecretKey ?: fail("vault_key_unavailable")
        } catch (failure: VaultFailure) { throw failure }
        catch (_: Exception) { fail("vault_key_unavailable") }
    }

    private fun writeKey(): SecretKey {
        try {
            val store = keyStore()
            if (store.containsAlias(KEY_ALIAS)) return existingKey()
            // Do not silently replace a missing key while an unreadable record
            // exists. Explicit delete recovers the slot after key loss.
            if (file.exists() || File(file.path + ".bak").exists()) fail("vault_key_unavailable")
            val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
            generator.init(KeyGenParameterSpec.Builder(KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(256).setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setRandomizedEncryptionRequired(true).setUserAuthenticationRequired(false).build())
            return generator.generateKey()
        } catch (failure: VaultFailure) { throw failure }
        catch (_: Exception) { fail("vault_key_unavailable") }
    }

    private fun aad(url: ByteArray, schema: Int): ByteArray = ByteBuffer.allocate(DOMAIN.size + 4 + 2 + url.size)
        .put(DOMAIN).putInt(schema).putShort(url.size.toShort()).put(url).array()

    private fun decodeUtf8(bytes: ByteArray): String = Charsets.UTF_8.newDecoder()
        .onMalformedInput(CodingErrorAction.REPORT).onUnmappableCharacter(CodingErrorAction.REPORT)
        .decode(ByteBuffer.wrap(bytes)).toString()

    private fun validate(record: JSONObject, writing: Boolean, category: String) {
        try {
            if (!record.has("schema") || !record.has("serverUrl") ||
                !record.has("token") || !record.has("expiresAt")) fail(category)
            val schema = integer(record.get("schema"), category)
            val expiry = integer(record.get("expiresAt"), category)
            if (schema !in 1L..SCHEMA.toLong() || expiry !in 1..MAX_EXPIRY ||
                (writing && expiry <= System.currentTimeMillis())) fail(category)
            val server = record.get("serverUrl") as? String ?: fail(category)
            val token = record.get("token") as? String ?: fail(category)
            val hasLoginSecret = schema == 2L
            if ((!hasLoginSecret && record.length() != 4) ||
                (hasLoginSecret && (record.length() != 6 || !record.has("username") || !record.has("password")))) fail(category)
            if (server.toByteArray(Charsets.UTF_8).size !in 1..256 || server.any { it <= ' ' || it == '\u007f' } ||
                server.endsWith('/')) fail(category)
            val uri = URI(server)
            if (uri.scheme !in listOf("http", "https") || uri.host.isNullOrEmpty() || uri.rawUserInfo != null ||
                uri.rawQuery != null || uri.rawFragment != null || uri.port > 65535 || uri.port == 0) fail(category)
            if (token.length !in 1..512 || token.any { it.code !in 0x21..0x7e } ||
                record.toString().toByteArray(Charsets.UTF_8).size > RECORD_CAP) fail(category)
            if (hasLoginSecret) {
                val username = record.get("username") as? String ?: fail(category)
                val password = record.get("password") as? String ?: fail(category)
                if (!username.matches(Regex("[A-Za-z0-9_.-]{1,32}")) ||
                    password.toByteArray(Charsets.UTF_8).size !in 4..1024 ||
                    password.any { it.isISOControl() }) fail(category)
            }
        } catch (failure: VaultFailure) { throw failure }
        catch (_: Exception) { fail(category) }
    }

    private fun integer(value: Any, category: String): Long = when (value) {
        is Int -> value.toLong()
        is Long -> value
        else -> fail(category)
    }

    private fun fail(category: String): Nothing = throw VaultFailure(category)
}
