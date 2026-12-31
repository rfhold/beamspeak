package io.beamspeak

import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.nio.file.Files
import java.nio.file.NoSuchFileException
import java.nio.file.Path
import java.nio.file.StandardCopyOption.ATOMIC_MOVE
import java.nio.file.StandardOpenOption.SYNC
import java.nio.file.StandardOpenOption.TRUNCATE_EXISTING
import java.nio.file.StandardOpenOption.WRITE
import java.security.KeyStore
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

internal object DeviceKey {
    private const val provider = "AndroidKeyStore"
    private const val alias = "io.beamspeak.identity.v1"
    private const val algorithm = "AES/GCM/NoPadding"

    private fun read(path: Path): ByteArray? = try {
        Files.readAllBytes(path)
    } catch (_: NoSuchFileException) {
        null
    }

    private fun generate(): SecretKey {
        val purposes = KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        val spec = KeyGenParameterSpec.Builder(alias, purposes)
            .setKeySize(256)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance("AES", provider).run {
            init(spec)
            generateKey()
        }
    }

    @Synchronized
    fun load(folder: Path): ByteArray {
        val legacy = folder.resolve("identity.key")
        val wrapped = folder.resolve("identity.gcm")
        val pending = folder.resolve("identity.pending")
        val store = KeyStore.getInstance(provider).apply { load(null) }
        val old = read(legacy)
        check(old == null || old.size == 32)
        var expected: ByteArray? = null
        try {
            var blob = read(wrapped)
            if (blob == null) {
                if (old == null) {
                    check(Files.notExists(folder.resolve("identity.alias")))
                    check(Files.notExists(folder.resolve("identity.key.room")))
                    check(Files.notExists(folder.resolve("identity.server")))
                }
                expected = ByteArray(64).also(SecureRandom()::nextBytes)
                old?.copyInto(expected)
                // Only resume an interrupted creation. Never replace a lost encrypted key.
                val key = if (store.containsAlias(alias)) {
                    check(Files.isRegularFile(pending)) { "Missing encrypted device key" }
                    checkNotNull(store.getKey(alias, null) as? SecretKey)
                } else {
                    if (Files.notExists(pending)) Files.createFile(pending)
                    generate()
                }
                val cipher = Cipher.getInstance(algorithm)
                cipher.init(Cipher.ENCRYPT_MODE, key)
                check(cipher.iv.size == 12)
                Files.write(pending, cipher.iv + cipher.doFinal(expected), WRITE, SYNC, TRUNCATE_EXISTING)
                Files.move(pending, wrapped, ATOMIC_MOVE)
                blob = Files.readAllBytes(wrapped)
            }
            check(blob.size == 12 + 64 + 16)
            val key = checkNotNull(store.getKey(alias, null) as? SecretKey)
            val cipher = Cipher.getInstance(algorithm)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, blob, 0, 12))
            val seed = cipher.doFinal(blob, 12, blob.size - 12)
            check(seed.size == 64 && (expected == null || MessageDigest.isEqual(seed, expected)))
            if (old != null) {
                check(MessageDigest.isEqual(seed.copyOfRange(0, 32), old))
                Files.delete(legacy)
            }
            return seed
        } finally {
            expected?.fill(0)
            old?.fill(0)
        }
    }
}
