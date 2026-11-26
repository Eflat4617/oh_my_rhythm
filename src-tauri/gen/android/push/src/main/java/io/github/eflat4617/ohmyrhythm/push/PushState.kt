package io.github.eflat4617.ohmyrhythm.push

import android.content.Context
import android.content.SharedPreferences

/**
 * What push keeps on this device besides its keys ([PushKeys]), in the app's preferences
 * `rhythm-push`: whether the person turned it on, whether Firebase gave a new token since the last
 * registration, the words Rust gave for the notifications ([PushWords]) and the ids of the pushes
 * already shown. None of it is a secret; like every app file it stays out of Android backup. The
 * choice is this device's alone: never in SQLite, a Rhythm backup or device sync.
 */
internal class PushState(context: Context) {
  companion object {
    private const val PREFERENCES = "rhythm-push"
    private const val ENABLED = "enabled"
    private const val TOKEN_CHANGED = "tokenChanged"
    private const val WORDS = "words"
    private const val SEEN = "seen"
    /** How long an id is remembered: a provider's redelivery comes within its time to live (an hour). */
    const val SEEN_MS = 8L * 24 * 60 * 60 * 1000
    const val MAX_SEEN = 256
  }

  private val preferences: SharedPreferences =
    context.applicationContext.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)

  var enabled: Boolean
    get() = preferences.getBoolean(ENABLED, false)
    set(value) {
      preferences.edit().putBoolean(ENABLED, value).commit()
    }

  var tokenChanged: Boolean
    get() = preferences.getBoolean(TOKEN_CHANGED, false)
    set(value) {
      preferences.edit().putBoolean(TOKEN_CHANGED, value).commit()
    }

  var words: String?
    get() = preferences.getString(WORDS, null)
    set(value) {
      preferences.edit().putString(WORDS, value).commit()
    }

  /** True the first time [id] comes within [SEEN_MS], and remembers it; false for a redelivery. */
  @Synchronized
  fun firstSighting(id: String, now: Long): Boolean {
    val seen = (preferences.getString(SEEN, "") ?: "").lineSequence()
      .mapNotNull { line ->
        val at = line.substringAfterLast('@', "").toLongOrNull() ?: return@mapNotNull null
        line.substringBeforeLast('@') to at
      }
      .filter { (_, at) -> now - at in 0 until SEEN_MS }
      .toMutableList()
    if (seen.any { (seenId, _) -> seenId == id }) return false
    seen.add(id to now)
    val kept = seen.takeLast(MAX_SEEN).joinToString("\n") { (seenId, at) -> "$seenId@$at" }
    preferences.edit().putString(SEEN, kept).commit()
    return true
  }

  /** Push turned off: the choice, the token's state and the shown ids go; the words stay. */
  fun reset() {
    preferences.edit().remove(ENABLED).remove(TOKEN_CHANGED).remove(SEEN).commit()
  }
}
