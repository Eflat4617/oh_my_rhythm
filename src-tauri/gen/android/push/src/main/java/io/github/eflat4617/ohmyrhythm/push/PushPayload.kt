package io.github.eflat4617.ohmyrhythm.push

import org.json.JSONException
import org.json.JSONObject

/**
 * An opened push: the JSON of crates/device-sync's PushPayload. `v` 1, the push's `id` (a
 * provider may deliver one twice), its `kind` and `at_ms`; a `notify` push also its `category`,
 * `title`, `body` and `target`. Anything else, or a field past the server's limits, is refused.
 */
class PushPayload private constructor(
  val id: String,
  val kind: String,
  val atMs: Long,
  val category: String?,
  val title: String?,
  val body: String?,
  val target: String?,
) {
  companion object {
    const val NOTIFY = "notify"
    const val SYNC = "sync"
    const val KEY = "key"

    private val ID = Regex("[0-9A-Za-z-]{1,64}")
    private val WORD = Regex("[a-z][a-z0-9_]{0,31}")

    fun parse(bytes: ByteArray): PushPayload? {
      val json = try {
        JSONObject(String(bytes, Charsets.UTF_8))
      } catch (_: JSONException) {
        return null
      }
      fun text(name: String): String? = if (json.isNull(name)) null else json.opt(name) as? String
      if (json.opt("v") != 1) return null
      val id = text("id")?.takeIf { ID.matches(it) } ?: return null
      val kind = text("kind")?.takeIf { it == NOTIFY || it == SYNC || it == KEY } ?: return null
      val atMs = (json.opt("at_ms") as? Number)?.toLong() ?: return null
      if (kind != NOTIFY) return PushPayload(id, kind, atMs, null, null, null, null)
      val category = text("category")?.takeIf { WORD.matches(it) } ?: return null
      val title = text("title")?.takeIf { it.isNotBlank() && it.codePointCount(0, it.length) <= 200 } ?: return null
      val body = text("body") ?: ""
      if (body.codePointCount(0, body.length) > 2000) return null
      val target = text("target") ?: ""
      if (target.toByteArray(Charsets.UTF_8).size > 512) return null
      return PushPayload(id, kind, atMs, category, title, body, target)
    }
  }
}
