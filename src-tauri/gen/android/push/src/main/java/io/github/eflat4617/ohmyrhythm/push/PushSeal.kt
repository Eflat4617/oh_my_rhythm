package io.github.eflat4617.ohmyrhythm.push

import java.security.GeneralSecurityException
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Opening a sealed push (docs/SYNC.md "Push"; the reference is crates/device-sync/src/push.rs,
 * whose golden text push-sealed.ndjson PushSealTest reads): a 12-byte nonce, then the ciphertext
 * with its 16-byte tag, AES-256-GCM under the push key this phone drew for its registration, with
 * "rhythm/push/v1", a zero byte and this device's id as associated data. A data message carries
 * the sealed bytes as `c`, in unpadded base64url, beside `v` "1". Plain JVM code, no Android.
 */
object PushSeal {
  const val KEY_BYTES = 32
  const val NONCE_BYTES = 12
  const val TAG_BYTES = 16
  /** The data message's format, its `v`. */
  const val DATA_VERSION = "1"
  /** The longest `c` a 4 KB data message carries (the server keeps payloads to 2,800 bytes). */
  const val MAX_SEALED_TEXT = 4096

  private val DOMAIN = "rhythm/push/v1".toByteArray(Charsets.US_ASCII)

  /** The associated data of a payload sealed for [device]. */
  fun associated(device: String): ByteArray = DOMAIN + byteArrayOf(0) + device.toByteArray(Charsets.UTF_8)

  /** The sealed bytes of a data message, or null when it is not one of this format. */
  fun sealedOf(data: Map<String, String>): ByteArray? {
    if (data["v"] != DATA_VERSION) return null
    val text = data["c"] ?: return null
    if (text.isEmpty() || text.length > MAX_SEALED_TEXT || text.endsWith("=")) return null
    return try {
      Base64.getUrlDecoder().decode(text)
    } catch (_: IllegalArgumentException) {
      null
    }
  }

  /** The payload's JSON bytes, or null when [sealed] was not sealed with [key] for [device]. */
  fun open(key: ByteArray, device: String, sealed: ByteArray): ByteArray? {
    if (key.size != KEY_BYTES || sealed.size < NONCE_BYTES + TAG_BYTES) return null
    return try {
      val cipher = Cipher.getInstance("AES/GCM/NoPadding")
      cipher.init(
        Cipher.DECRYPT_MODE,
        SecretKeySpec(key, "AES"),
        GCMParameterSpec(TAG_BYTES * 8, sealed, 0, NONCE_BYTES),
      )
      cipher.updateAAD(associated(device))
      cipher.doFinal(sealed, NONCE_BYTES, sealed.size - NONCE_BYTES)
    } catch (_: GeneralSecurityException) {
      null
    }
  }

  fun hex(bytes: ByteArray): String = bytes.joinToString("") { "%02x".format(it.toInt() and 0xff) }

  fun unhex(text: String): ByteArray? {
    if (text.length % 2 != 0 || !text.all { it in '0'..'9' || it in 'a'..'f' }) return null
    return ByteArray(text.length / 2) { text.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
  }
}
