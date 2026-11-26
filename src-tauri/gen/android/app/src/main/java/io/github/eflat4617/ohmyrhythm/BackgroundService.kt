package io.github.eflat4617.ohmyrhythm

import android.app.AlarmManager
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.SharedPreferences
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.os.PowerManager
import android.os.SystemClock
import app.tauri.plugin.JSObject

/**
 * 백그라운드 계속 실행 (PHASE6-PLAN §2.4, B33): a foreground service of type dataSync that keeps
 * the app's process, and the Rust loop in it (the feed, new-notice alerts, 다시 맞추기 detection,
 * seat checks, device sync), out of Android's freezing of apps in the background, while the
 * person has turned it on. It does no work of its own.
 *
 * With the screen off the CPU sleeps, and the loop's timers with it: an exact while-idle alarm
 * ([BackgroundWake]) wakes the phone every [WAKE_MINUTES] and holds a partial wake lock for
 * [WAKE_HOLD_MS] so the loop takes a turn (Doze lets an app such alarms at most once in nine
 * minutes, and its standby bucket can space them further).
 *
 * Rust (src-tauri/src/background_android.rs) turns it on and off through [BridgePlugin] and gives
 * the words of its notification. The choice and the words stay here, on this device only, so that
 * [MainActivity] can start it again whenever the app comes to the front: Android 15 and later stop
 * a dataSync service after six hours in the background in a day ([onTimeout]) and reset that count
 * when the app is in front. The service never starts itself in the background or after a reboot.
 */
class BackgroundService : Service() {
  companion object {
    /** Its notification channel, created here: it must exist before [startForeground]. */
    const val CHANNEL = "background"
    /** Outside the notification plugin's ids (scheduled ones positive, immediate ones -2^30..-1). */
    const val NOTIFICATION_ID = -0x60000000
    const val WAKE_MINUTES = 15
    const val WAKE_HOLD_MS = 90_000L

    const val STOPPED_TIMEOUT = "timeout"
    const val STOPPED_REFUSED = "refused"

    private const val PREFERENCES = "rhythm-background"
    private const val ENABLED = "enabled"
    private const val TITLE = "title"
    private const val TEXT = "text"
    private const val CHANNEL_NAME = "channelName"
    private const val CHANNEL_DESCRIPTION = "channelDescription"
    private const val STOPPED = "stopped"
    private const val STOPPED_AT = "stoppedAt"
    private const val STARTED_AT = "startedAt"
    private const val WAKES = "wakes"
    private const val LAST_WAKE_AT = "lastWakeAt"

    /** True from [onCreate] to [onDestroy] in this process. */
    @Volatile
    var running = false
      private set

    private var wakeLock: PowerManager.WakeLock? = null

    private fun preferences(context: Context): SharedPreferences =
      context.applicationContext.getSharedPreferences(PREFERENCES, Context.MODE_PRIVATE)

    /** What the settings show: the choice, whether it runs, why Android stopped it, the wakes. */
    fun state(context: Context): JSObject {
      val saved = preferences(context)
      return JSObject()
        .put("enabled", saved.getBoolean(ENABLED, false))
        .put("running", running)
        .put("stopped", saved.getString(STOPPED, "") ?: "")
        .put("stoppedAt", saved.getLong(STOPPED_AT, 0L))
        .put("startedAt", saved.getLong(STARTED_AT, 0L))
        .put("wakes", saved.getLong(WAKES, 0L))
        .put("lastWakeAt", saved.getLong(LAST_WAKE_AT, 0L))
        .put("sdk", Build.VERSION.SDK_INT)
    }

    /**
     * Turns it on (with the words of its notification) or off, after the person pressed the
     * switch, so the app is in front and may start a foreground service.
     */
    fun set(context: Context, enabled: Boolean, title: String?, text: String?, channelName: String?, channelDescription: String?) {
      val edit = preferences(context).edit().putBoolean(ENABLED, enabled).putString(STOPPED, "").putLong(STOPPED_AT, 0L)
      if (enabled) {
        title?.let { edit.putString(TITLE, it) }
        text?.let { edit.putString(TEXT, it) }
        channelName?.let { edit.putString(CHANNEL_NAME, it) }
        channelDescription?.let { edit.putString(CHANNEL_DESCRIPTION, it) }
      }
      edit.commit()
      val intent = Intent(context, BackgroundService::class.java)
      if (enabled) context.startForegroundService(intent) else context.stopService(intent)
    }

    /** The app came to the front: start it again if it is on and not running (MainActivity). */
    fun resume(context: Context) {
      if (running || !preferences(context).getBoolean(ENABLED, false)) return
      try {
        context.startForegroundService(Intent(context, BackgroundService::class.java))
      } catch (error: Exception) {
        record(context, STOPPED_REFUSED)
      }
    }

    private fun record(context: Context, reason: String) {
      preferences(context).edit().putString(STOPPED, reason).putLong(STOPPED_AT, System.currentTimeMillis()).apply()
    }

    private fun wakeIntent(context: Context): PendingIntent = PendingIntent.getBroadcast(
      context, 0, Intent(context, BackgroundWake::class.java),
      PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
    )

    /** The next wake, exact if Android allows the app exact alarms, else inexact. */
    internal fun scheduleWake(context: Context) {
      val alarms = context.getSystemService(AlarmManager::class.java) ?: return
      val at = SystemClock.elapsedRealtime() + WAKE_MINUTES * 60_000L
      val wake = wakeIntent(context)
      try {
        if (Build.VERSION.SDK_INT < 31 || alarms.canScheduleExactAlarms()) {
          alarms.setExactAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, at, wake)
        } else {
          alarms.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, at, wake)
        }
      } catch (error: SecurityException) {
        alarms.setAndAllowWhileIdle(AlarmManager.ELAPSED_REALTIME_WAKEUP, at, wake)
      }
    }

    private fun cancelWake(context: Context) {
      context.getSystemService(AlarmManager::class.java)?.cancel(wakeIntent(context))
    }

    /** A wake: keep the CPU up for the loop's turn and count it (the measurement reads it). */
    internal fun woke(context: Context) {
      val power = context.getSystemService(PowerManager::class.java) ?: return
      val lock = wakeLock ?: power.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "Rhythm:background").also {
        it.setReferenceCounted(false)
        wakeLock = it
      }
      lock.acquire(WAKE_HOLD_MS)
      val saved = preferences(context)
      saved.edit().putLong(WAKES, saved.getLong(WAKES, 0L) + 1).putLong(LAST_WAKE_AT, System.currentTimeMillis()).apply()
    }

    private fun release() {
      wakeLock?.let { if (it.isHeld) it.release() }
    }
  }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onCreate() {
    super.onCreate()
    running = true
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val saved = preferences(this)
    // A start asked of the system must be answered with startForeground, even one that comes
    // after the person turned it off again.
    try {
      if (Build.VERSION.SDK_INT >= 29) {
        startForeground(NOTIFICATION_ID, notification(saved), ServiceInfo.FOREGROUND_SERVICE_TYPE_DATA_SYNC)
      } else {
        startForeground(NOTIFICATION_ID, notification(saved))
      }
    } catch (error: Exception) {
      // ForegroundServiceStartNotAllowedException (the six hours are used up, or the app is not
      // in front), or a missing permission: it stays off until the app comes to the front again.
      record(this, STOPPED_REFUSED)
      stopSelf()
      return START_NOT_STICKY
    }
    if (!saved.getBoolean(ENABLED, false)) {
      stopSelf()
      return START_NOT_STICKY
    }
    saved.edit().putString(STOPPED, "").putLong(STOPPED_AT, 0L).putLong(STARTED_AT, System.currentTimeMillis())
      .putLong(WAKES, 0L).putLong(LAST_WAKE_AT, 0L).apply()
    scheduleWake(this)
    // Not sticky: the loop lives in the app's process with the activity, so a service the system
    // brought back alone would keep nothing running.
    return START_NOT_STICKY
  }

  /** Android 15+: six hours of dataSync in the background in a day. Stop within seconds, as asked. */
  override fun onTimeout(startId: Int, fgsType: Int) {
    record(this, STOPPED_TIMEOUT)
    stopSelf()
  }

  override fun onDestroy() {
    running = false
    cancelWake(this)
    release()
    super.onDestroy()
  }

  private fun notification(saved: SharedPreferences): Notification {
    val manager = getSystemService(NotificationManager::class.java)
    val channel = NotificationChannel(
      CHANNEL, saved.getString(CHANNEL_NAME, null) ?: "Rhythm", NotificationManager.IMPORTANCE_LOW,
    ).apply {
      description = saved.getString(CHANNEL_DESCRIPTION, null)
      setShowBadge(false)
      lockscreenVisibility = Notification.VISIBILITY_PUBLIC
    }
    manager?.createNotificationChannel(channel)
    // Opens the app as its launcher icon does (the activity is singleTask).
    val open = packageManager.getLaunchIntentForPackage(packageName)
      ?: Intent(this, MainActivity::class.java).setAction(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
    val content = PendingIntent.getActivity(this, 0, open, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    val text = saved.getString(TEXT, null) ?: ""
    val builder = Notification.Builder(this, CHANNEL)
      .setSmallIcon(android.R.drawable.ic_dialog_info)
      .setContentTitle(saved.getString(TITLE, null) ?: "Rhythm")
      .setContentText(text)
      .setStyle(Notification.BigTextStyle().bigText(text))
      .setContentIntent(content)
      .setOngoing(true)
      .setShowWhen(false)
      .setCategory(Notification.CATEGORY_SERVICE)
      .setVisibility(Notification.VISIBILITY_PUBLIC)
    if (Build.VERSION.SDK_INT >= 31) builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
    return builder.build()
  }
}

/** The quarter-hourly wake of [BackgroundService] while it runs; not exported. */
class BackgroundWake : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    if (!BackgroundService.running) return
    BackgroundService.woke(context)
    BackgroundService.scheduleWake(context)
  }
}
