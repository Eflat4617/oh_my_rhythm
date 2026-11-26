package io.github.eflat4617.ohmyrhythm.push

import android.content.Context
import android.util.Log

/**
 * What a data message does (PHASE8-PLAN §2.6; docs/SYNC.md "Push"). It opens with this phone's
 * push key for its device, or it is dropped; one already shown (a provider may deliver it twice)
 * is dropped too. `notify` shows a notification. `sync` asks a running app for a sync round and is
 * dropped when no app runs. `key` asks a running app to send the account key (the runner does,
 * in its next round); with no app running it shows a quiet notification that opening Rhythm lets
 * the server go on (a Kotlin that sends the key itself is later work, PHASE8-PLAN F2). The log
 * names what happened, never a word of a push.
 */
internal object PushInbox {
  private const val TAG = "RhythmPush"

  fun receive(context: Context, data: Map<String, String>) {
    val state = PushState(context)
    if (!state.enabled) {
      Log.i(TAG, "a push while push is off: dropped")
      return
    }
    val sealed = PushSeal.sealedOf(data)
    if (sealed == null) {
      Log.w(TAG, "a data message not of this format: dropped")
      return
    }
    val keys = PushKeys.read(context)
    if (keys == null) {
      Log.w(TAG, "no push key on this device: dropped")
      return
    }
    val opened = try {
      keys.keys.firstNotNullOfOrNull { PushSeal.open(it, keys.device, sealed) }
    } finally {
      keys.wipe()
    }
    val payload = opened?.let(PushPayload::parse)
    opened?.fill(0)
    if (payload == null) {
      Log.w(TAG, "a push that does not open for this device: dropped")
      return
    }
    if (!state.firstSighting(payload.id, System.currentTimeMillis())) {
      Log.i(TAG, "a push already shown: dropped")
      return
    }
    val words = PushWords.parse(state.words)
    when (payload.kind) {
      PushPayload.NOTIFY -> {
        PushNotifier.show(context, payload, words)
        Log.i(TAG, "notify: shown")
      }
      PushPayload.SYNC -> Log.i(TAG, if (PushPlugin.deliver(PushPayload.SYNC)) "sync: handed to the app" else "sync: no app running")
      PushPayload.KEY -> if (PushPlugin.deliver(PushPayload.KEY)) {
        Log.i(TAG, "key: handed to the app")
      } else {
        PushNotifier.showKeyWaiting(context, payload, words)
        Log.i(TAG, "key: no app running, shown")
      }
    }
  }

  /** Firebase gave a new token: the registration is stale until the app registers again. */
  fun tokenChanged(context: Context) {
    val state = PushState(context)
    if (!state.enabled) return
    state.tokenChanged = true
    PushPlugin.deliver(PushPlugin.TOKEN)
  }
}
