package io.github.eflat4617.ohmyrhythm.push

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.util.Arrays
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The push keys and the device id they open payloads for (PHASE8-PLAN §2.6): one file in the app's
 * noBackupFilesDir, sealed with AES-GCM under a key AndroidKeyStore generates for the app and never
 * exports. Backup and device transfer carry none of the app's files (data_extraction_rules.xml),
 * and uninstalling the app or clearing its data deletes the key with the file.
 *
 * The newest key is the registration's; the one before it stays so that a push sealed just before
 * a new registration still opens. The file is [VERSION], the number of keys, the keys, then the
 * device id in UTF-8. Key bytes are zeroed once used; they are never logged or returned to Rust
 * apart from the new key of [PushPlugin.enable], which Rust sends to the server.
 */
internal object PushKeys {
  private const val ALIAS = "rhythm-push"
  private const val FILE = "rhythm-push.keys"
  private const val VERSION: Byte = 1
  private const val MAX_KEYS = 2
  private val AAD = "rhythm/push-keys/v1".toByteArray(Charsets.US_ASCII)

  class Keys(val device: String, val keys: List<ByteArray>) {
    fun wipe() = keys.forEach { Arrays.fill(it, 0) }
  }

  private fun file(context: Context) = File(context.applicationContext.noBackupFilesDir, FILE)

  private fun wrappingKey(create: Boolean): SecretKey? {
    val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    (store.getKey(ALIAS, null) as? SecretKey)?.let { return it }
    if (!create) return null
    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
    generator.init(
      KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
        .setKeySize(256)
        .build(),
    )
    return generator.generateKey()
  }

  /** The keys, or null when there are none or they cannot be read (the next registration writes new ones). */
  @Synchronized
  fun read(context: Context): Keys? {
    val sealed = try {
      file(context).takeIf { it.isFile }?.readBytes()
    } catch (_: IOException) {
      null
    } ?: return null
    val plain = try {
      val key = wrappingKey(create = false) ?: return null
      if (sealed.size < 12 + 16) return null
      val cipher = Cipher.getInstance("AES/GCM/NoPadding")
      cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed, 0, 12))
      cipher.updateAAD(AAD)
      cipher.doFinal(sealed, 12, sealed.size - 12)
    } catch (_: GeneralSecurityException) {
      return null
    } catch (_: IOException) {
      return null
    }
    try {
      if (plain.size < 2 || plain[0] != VERSION) return null
      val count = plain[1].toInt()
      val keysEnd = 2 + count * PushSeal.KEY_BYTES
      if (count !in 1..MAX_KEYS || plain.size <= keysEnd) return null
      val keys = (0 until count).map { plain.copyOfRange(2 + it * PushSeal.KEY_BYTES, 2 + (it + 1) * PushSeal.KEY_BYTES) }
      return Keys(String(plain, keysEnd, plain.size - keysEnd, Charsets.UTF_8), keys)
    } finally {
      Arrays.fill(plain, 0)
    }
  }

  /** Keeps [newKey] as the registration's key for [device], with the one before it if it was for the same device. */
  @Synchronized
  fun write(context: Context, device: String, newKey: ByteArray) {
    val before = read(context)
    val keys = mutableListOf(newKey.copyOf())
    if (before != null && before.device == device) keys.add(before.keys.first().copyOf())
    before?.wipe()
    val deviceBytes = device.toByteArray(Charsets.UTF_8)
    val plain = ByteArray(2 + keys.size * PushSeal.KEY_BYTES + deviceBytes.size)
    plain[0] = VERSION
    plain[1] = keys.size.toByte()
    keys.forEachIndexed { index, key -> key.copyInto(plain, 2 + index * PushSeal.KEY_BYTES) }
    deviceBytes.copyInto(plain, 2 + keys.size * PushSeal.KEY_BYTES)
    keys.forEach { Arrays.fill(it, 0) }
    try {
      val cipher = Cipher.getInstance("AES/GCM/NoPadding")
      cipher.init(Cipher.ENCRYPT_MODE, wrappingKey(create = true))
      cipher.updateAAD(AAD)
      val sealed = cipher.iv + cipher.doFinal(plain)
      val target = file(context)
      val partial = File(target.parentFile, "$FILE.part")
      partial.writeBytes(sealed)
      if (!partial.renameTo(target)) {
        partial.delete()
        throw IOException("rename")
      }
    } finally {
      Arrays.fill(plain, 0)
    }
  }

  /** Deletes the keys (push turned off): what is still on its way no longer opens. */
  @Synchronized
  fun clear(context: Context) {
    file(context).delete()
    File(file(context).parentFile, "$FILE.part").delete()
  }
}
