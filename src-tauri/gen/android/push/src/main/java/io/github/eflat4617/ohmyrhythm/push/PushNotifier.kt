package io.github.eflat4617.ohmyrhythm.push

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import java.security.MessageDigest
import org.json.JSONException
import org.json.JSONObject

/**
 * The words of push's notifications, which Rust gives at every start (src-tauri/src/push.rs,
 * `PushPlugin.configure`) and [PushState] keeps for a push that comes while the app is closed: the
 * channel of each category, the channels themselves (the ones Rust's notifications use, and one of
 * push's own), and the words of the notification a `key` push shows when no app is running.
 */
internal class PushWords private constructor(private val json: JSONObject) {
  class Channel(val id: String, val name: String, val description: String, val importance: Int)

  companion object {
    fun parse(text: String?): PushWords? = try {
      text?.let { PushWords(JSONObject(it)) }
    } catch (_: JSONException) {
      null
    }
  }

  fun channelFor(category: String?): Channel? {
    val routes = json.optJSONObject("routes")
    val id = category?.let { routes?.optString(it, "")?.takeIf(String::isNotEmpty) } ?: json.optString("fallback", "")
    return channel(id)
  }

  fun channel(id: String): Channel? {
    val channels = json.optJSONArray("channels") ?: return null
    for (index in 0 until channels.length()) {
      val channel = channels.optJSONObject(index) ?: continue
      if (channel.optString("id") == id) {
        return Channel(id, channel.optString("name", id), channel.optString("description", ""), channel.optInt("importance", 3))
      }
    }
    return null
  }

  val keyChannel: Channel? get() = channel(json.optJSONObject("key")?.optString("channel", "") ?: "")
  val keyTitle: String get() = json.optJSONObject("key")?.optString("title", "") ?: ""
  val keyBody: String get() = json.optJSONObject("key")?.optString("body", "") ?: ""
}

/**
 * Shows a push as the app's own notification: on the channel of its category, which Rust's
 * notifications use too, and with the tap the notification plugin understands (its intent extras,
 * TauriNotificationManager.buildIntent in tauri-plugin-notification 2.8.1). A tap starts or
 * resumes MainActivity; the plugin hands the notification's actionTypeId `rhythm:push:<target>` to
 * Rust (proactive/notifier_android.rs), as it does for the scheduled reminders, which also carry
 * their target rather than a one-use token. Neither Rust nor the network is needed to show it.
 */
internal object PushNotifier {
  // The notification plugin's extras for a tap (TauriNotificationManager.kt).
  private const val NOTIFICATION_ID = "NotificationId"
  private const val USER_ACTION = "NotificationUserAction"
  private const val NOTIFICATION_OBJECT = "LocalNotficationObject"
  private const val TAP = "tap"
  private const val TAP_PREFIX = "rhythm:push:"
  private const val MAIN_ACTIVITY = "io.github.eflat4617.ohmyrhythm.MainActivity"
  private const val MAX_AGE_MS = 7L * 24 * 60 * 60 * 1000

  /**
   * Ids below the notification plugin's (scheduled ones positive, immediate ones -2^30..-1) and
   * above BackgroundService's: -0x5FFFFFFF..-0x50000000, from the push's id.
   */
  fun idOf(pushId: String): Int {
    val digest = MessageDigest.getInstance("SHA-256").digest(pushId.toByteArray(Charsets.UTF_8))
    val value = ((digest[0].toInt() and 0xff) shl 24) or ((digest[1].toInt() and 0xff) shl 16) or
      ((digest[2].toInt() and 0xff) shl 8) or (digest[3].toInt() and 0xff)
    return -0x50000000 - (value and 0x0fffffff)
  }

  /** The channel exists once Rust made it; a push that comes first makes it with Rust's words. */
  private fun ensure(context: Context, channel: PushWords.Channel?): String {
    val manager = context.getSystemService(NotificationManager::class.java)
    val wanted = channel ?: PushWords.Channel("push", "Rhythm", "", NotificationManager.IMPORTANCE_DEFAULT)
    if (manager != null && manager.getNotificationChannel(wanted.id) == null) {
      manager.createNotificationChannel(
        NotificationChannel(wanted.id, wanted.name, wanted.importance.coerceIn(1, 5)).apply {
          description = wanted.description
          // The lock screen shows that one came, not what it says (as Rust's channels).
          lockscreenVisibility = Notification.VISIBILITY_PRIVATE
          enableVibration(true)
        },
      )
    }
    return wanted.id
  }

  private fun tapIntent(context: Context, id: Int, target: String): PendingIntent {
    val source = JSONObject().put("id", id).put("actionTypeId", TAP_PREFIX + target).toString()
    val intent = (context.packageManager.getLaunchIntentForPackage(context.packageName) ?: Intent().setClassName(context, MAIN_ACTIVITY))
      .setAction(Intent.ACTION_MAIN)
      .addCategory(Intent.CATEGORY_LAUNCHER)
      .setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP or Intent.FLAG_ACTIVITY_CLEAR_TOP)
      .putExtra(NOTIFICATION_ID, id)
      .putExtra(USER_ACTION, TAP)
      .putExtra(NOTIFICATION_OBJECT, source)
    return PendingIntent.getActivity(context, id, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
  }

  private fun post(context: Context, id: Int, channel: String, title: String, body: String, at: Long, target: String) {
    val manager = context.getSystemService(NotificationManager::class.java) ?: return
    val builder = Notification.Builder(context, channel)
      .setSmallIcon(android.R.drawable.ic_dialog_info)
      .setContentTitle(title)
      // One line in the shade, every line when expanded (as Rust's notifications).
      .setContentText(body.replace('\n', ' '))
      .setStyle(Notification.BigTextStyle().bigText(body))
      .setContentIntent(tapIntent(context, id, target))
      .setAutoCancel(true)
      .setVisibility(Notification.VISIBILITY_PRIVATE)
    // The server's time of the push, which quiet hours may have held for up to a week (its longest
    // expiry); anything else (a wrong clock) shows when it came. Android drops a notification whose
    // time is weeks old.
    val now = System.currentTimeMillis()
    builder.setWhen(if (at in (now - MAX_AGE_MS)..(now + 60_000)) at else now).setShowWhen(true)
    manager.notify(id, builder.build())
  }

  /** A `notify` push. Without the notification permission Android shows nothing, as for every notification. */
  fun show(context: Context, payload: PushPayload, words: PushWords?) {
    val channel = ensure(context, words?.channelFor(payload.category))
    post(context, idOf(payload.id), channel, payload.title ?: return, payload.body ?: "", payload.atMs, payload.target ?: "")
  }

  /** A `key` push with no app running: a quiet notification that opening Rhythm lets the server go on. */
  fun showKeyWaiting(context: Context, payload: PushPayload, words: PushWords?) {
    val title = words?.keyTitle?.takeIf(String::isNotEmpty) ?: return
    val channel = ensure(context, words.keyChannel)
    post(context, idOf(payload.id), channel, title, words.keyBody, payload.atMs, "key")
  }
}
