package io.github.eflat4617.ohmyrhythm.push

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log

/**
 * The emulator check's way in, in debug builds only (scripts/android-app-check.mjs --scenario
 * push): the emulator has no Google Play services, so no token and no FCM. CHECK_KEYS keeps a push
 * key (hex) for a device and turns push on, as [PushPlugin.enable] does after Firebase gave a
 * token; CHECK_OFF turns it off as [PushPlugin.disable] does; CHECK_DELIVER hands a data message
 * (`v`, `c`) to [PushInbox] as [PushService] does.
 */
class PushCheckReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    val state = PushState(context)
    when (intent.action) {
      "io.github.eflat4617.ohmyrhythm.push.CHECK_KEYS" -> {
        val key = intent.getStringExtra("key")?.let(PushSeal::unhex)
        val device = intent.getStringExtra("device")
        if (key == null || key.size != PushSeal.KEY_BYTES || device.isNullOrEmpty()) {
          Log.w("RhythmPush", "check: no key or device")
          return
        }
        PushKeys.write(context, device, key)
        key.fill(0)
        state.enabled = true
        Log.i("RhythmPush", "check: keys kept")
      }
      "io.github.eflat4617.ohmyrhythm.push.CHECK_OFF" -> {
        state.reset()
        PushKeys.clear(context)
        Log.i("RhythmPush", "check: off")
      }
      "io.github.eflat4617.ohmyrhythm.push.CHECK_DELIVER" -> {
        val data = mutableMapOf<String, String>()
        intent.getStringExtra("v")?.let { data["v"] = it }
        intent.getStringExtra("c")?.let { data["c"] = it }
        PushInbox.receive(context, data)
      }
    }
  }
}
