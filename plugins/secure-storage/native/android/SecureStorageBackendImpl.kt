package dev.istmo.plugins.securestorage

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.AtomicFile
import dev.istmo.runtime.BackendException
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.spec.GCMParameterSpec
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import javax.crypto.SecretKey as CryptoKey

/**
 * Reference backend for `istmo.secure_storage`: values encrypted with an
 * AES-256-GCM key of the Android Keystore, one file per value under
 * `Context.getNoBackupFilesDir()/istmo-secure-storage/<namespace>/<key>`.
 *
 * One Keystore key per app ([KEY_ALIAS]), created on the first write, with
 * no user authentication: values are readable whenever the app runs. The
 * key never leaves the Keystore (hardware-backed where the device has
 * it). The no-backup directory is left out of Auto Backup and device
 * transfer, so values stay on this device, like the key that decrypts
 * them.
 *
 * Each file is `[1][IV length][IV][ciphertext + tag]`, with the namespace
 * and key as associated data: a file copied under another name does not
 * decrypt. A file the key cannot open (the Keystore entry was lost, or
 * the file was damaged) reads as `SecureStorageError.Corrupted`. Writes go
 * through `AtomicFile` (a reader never sees half a file).
 */
class SecureStorageBackendImpl(context: Context) : SecureStorageBackend {

    private val root = File(context.applicationContext.noBackupFilesDir, ROOT_DIR)

    /** Serialises key creation and file replacement. */
    private val lock = Any()

    override suspend fun availability(): StorageAvailability = withContext(Dispatchers.IO) {
        try {
            keyStore()
            StorageAvailability.Available
        } catch (e: GeneralSecurityException) {
            StorageAvailability.Unavailable("Android Keystore: ${e.javaClass.simpleName}")
        } catch (e: IOException) {
            StorageAvailability.Unavailable("Android Keystore: ${e.javaClass.simpleName}")
        }
    }

    override suspend fun get(namespace: Namespace, key: SecretKey): SecretValue? =
        withContext(Dispatchers.IO) {
            val file = AtomicFile(fileOf(namespace, key))
            val stored = try {
                file.readFully()
            } catch (e: FileNotFoundException) {
                return@withContext null
            } catch (e: IOException) {
                throw backend("read", e)
            }
            val cryptoKey = guarded { existingKey() }
                ?: throw BackendException(SecureStorageError.Corrupted)
            SecretValue(open(cryptoKey, stored, associatedData(namespace, key)))
        }

    override suspend fun set(namespace: Namespace, key: SecretKey, value: SecretValue) {
        withContext(Dispatchers.IO) {
            val path = fileOf(namespace, key)
            if (value.bytes.size > MAX_VALUE_BYTES) {
                throw BackendException(SecureStorageError.ValueTooLarge)
            }
            synchronized(lock) {
                val sealed = guarded { seal(keyForWriting(), value.bytes, associatedData(namespace, key)) }
                val dir = path.parentFile
                if (dir != null && !dir.isDirectory && !dir.mkdirs()) {
                    throw BackendException(SecureStorageError.Backend("cannot create $dir"))
                }
                val file = AtomicFile(path)
                val out = try {
                    file.startWrite()
                } catch (e: IOException) {
                    throw backend("write", e)
                }
                try {
                    out.write(sealed)
                    file.finishWrite(out)
                } catch (e: IOException) {
                    file.failWrite(out)
                    throw backend("write", e)
                }
            }
        }
    }

    override suspend fun delete(namespace: Namespace, key: SecretKey) {
        withContext(Dispatchers.IO) {
            val path = fileOf(namespace, key)
            synchronized(lock) { AtomicFile(path).delete() }
        }
    }

    override suspend fun clear(namespace: Namespace) {
        withContext(Dispatchers.IO) {
            val dir = dirOf(namespace)
            synchronized(lock) {
                if (dir.exists() && !dir.deleteRecursively()) {
                    throw BackendException(SecureStorageError.Backend("cannot delete $dir"))
                }
            }
        }
    }

    private fun dirOf(namespace: Namespace): File {
        if (!isValidName(namespace.value)) {
            throw BackendException(SecureStorageError.InvalidNamespace)
        }
        return File(root, namespace.value)
    }

    private fun fileOf(namespace: Namespace, key: SecretKey): File {
        val dir = dirOf(namespace)
        if (!isValidName(key.value)) {
            throw BackendException(SecureStorageError.InvalidKey)
        }
        return File(dir, key.value)
    }

    private fun keyStore(): KeyStore =
        KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }

    private fun existingKey(): CryptoKey? = keyStore().getKey(KEY_ALIAS, null) as? CryptoKey

    private fun keyForWriting(): CryptoKey {
        existingKey()?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(KEY_BITS)
                .build(),
        )
        return generator.generateKey()
    }

    /** Encrypt with a fresh IV the Keystore picks (randomized encryption). */
    private fun seal(cryptoKey: CryptoKey, plain: ByteArray, aad: ByteArray): ByteArray {
        val cipher = Cipher.getInstance(TRANSFORMATION)
        cipher.init(Cipher.ENCRYPT_MODE, cryptoKey)
        cipher.updateAAD(aad)
        val sealed = cipher.doFinal(plain)
        val iv = cipher.iv
        val out = ByteArray(2 + iv.size + sealed.size)
        out[0] = FORMAT_V1
        out[1] = iv.size.toByte()
        iv.copyInto(out, 2)
        sealed.copyInto(out, 2 + iv.size)
        return out
    }

    private fun open(cryptoKey: CryptoKey, stored: ByteArray, aad: ByteArray): ByteArray {
        if (stored.size < 2 || stored[0] != FORMAT_V1) {
            throw BackendException(SecureStorageError.Corrupted)
        }
        val ivLength = stored[1].toInt() and 0xff
        if (ivLength == 0 || stored.size < 2 + ivLength + TAG_BITS / 8) {
            throw BackendException(SecureStorageError.Corrupted)
        }
        return try {
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(
                Cipher.DECRYPT_MODE,
                cryptoKey,
                GCMParameterSpec(TAG_BITS, stored, 2, ivLength),
            )
            cipher.updateAAD(aad)
            cipher.doFinal(stored, 2 + ivLength, stored.size - 2 - ivLength)
        } catch (e: GeneralSecurityException) {
            // A wrong tag (damaged file, other key) or a key the Keystore
            // invalidated: the value is gone for good.
            throw BackendException(SecureStorageError.Corrupted)
        }
    }

    /** Keystore failures as `Backend` errors naming only the exception type. */
    private inline fun <T> guarded(block: () -> T): T =
        try {
            block()
        } catch (e: GeneralSecurityException) {
            throw BackendException(SecureStorageError.Backend("Android Keystore: ${e.javaClass.simpleName}"))
        } catch (e: IOException) {
            throw backend("keystore", e)
        }

    private fun backend(action: String, e: IOException): BackendException =
        BackendException(SecureStorageError.Backend("$action: ${e.javaClass.simpleName}"))

    companion object {
        /** Mirrors `istmo_secure_storage::MAX_NAME_LEN`. */
        const val MAX_NAME_LEN = 64

        /** Mirrors `istmo_secure_storage::MAX_VALUE_BYTES`. */
        const val MAX_VALUE_BYTES = 16 * 1024

        private const val ROOT_DIR = "istmo-secure-storage"
        private const val ANDROID_KEYSTORE = "AndroidKeyStore"
        private const val KEY_ALIAS = "dev.istmo.secure_storage.v1"
        private const val KEY_BITS = 256
        private const val TAG_BITS = 128
        private const val TRANSFORMATION = "AES/GCM/NoPadding"
        private const val FORMAT_V1: Byte = 1

        /** Mirrors `istmo_secure_storage::is_valid_name`. */
        @JvmStatic
        fun isValidName(name: String): Boolean =
            name.isNotEmpty() &&
                name.length <= MAX_NAME_LEN &&
                !name.startsWith(".") &&
                name.all { it in 'a'..'z' || it in 'A'..'Z' || it in '0'..'9' || it == '.' || it == '_' || it == '-' }

        private fun associatedData(namespace: Namespace, key: SecretKey): ByteArray =
            "dev.istmo.secure_storage\u0000${namespace.value}\u0000${key.value}".toByteArray(Charsets.UTF_8)
    }
}
