package io.github.eflat4617.ohmyrhythm.push

import android.app.Activity
import android.webkit.WebView
import androidx.appcompat.app.AppCompatActivity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import com.google.firebase.messaging.FirebaseMessaging
import java.security.SecureRandom
import java.util.TimeZone

@InvokeArg
class PushConfigureArgs {
  lateinit var words: String
}

@InvokeArg
class PushEnableArgs {
  lateinit var device: String
}

/**
 * Server push's half of the bridge (PHASE8-PLAN §2.6), driven from Rust (src-tauri/src/push_android.rs)
 * like BridgePlugin; the page never calls it and no capability grants it. Rust registers it by name,
 * so an APK built without the :push module simply has no such class and Rust says push is not in
 * this build.
 *
 * [enable] asks Firebase for the token (the manifest turns automatic tokens off), draws a new
 * 32-byte push key and keeps it ([PushKeys]); Rust registers the two with the account's server.
 * [disable] deletes the keys and the token. A push a running app should act on (`sync`, `key`, a
 * new token) reaches Rust as the event `push` on the listener Rust registers.
 */
@TauriPlugin
class PushPlugin(private val activity: Activity) : Plugin(activity) {
  companion object {
    const val EVENT = "push"
    const val TOKEN = "token"
    private val DEVICE = Regex("[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")

    @Volatile
    private var current: PushPlugin? = null

    /** Hands [kind] to Rust when the app runs and listens; false when no app does. */
    fun deliver(kind: String): Boolean {
      val plugin = current ?: return false
      if (!plugin.hasListener(EVENT)) return false
      plugin.trigger(EVENT, JSObject().put("kind", kind))
      return true
    }
  }

  private val state = PushState(activity)

  override fun load(webView: WebView) {
    super.load(webView)
    current = this
  }

  override fun onDestroy(activity: AppCompatActivity) {
    if (current === this) current = null
  }

  /** The words of push's notifications, which Rust gives at every start ([PushWords]). */
  @Command
  fun configure(invoke: Invoke) {
    val args = invoke.parseArgs(PushConfigureArgs::class.java)
    if (PushWords.parse(args.words) == null) {
      invoke.reject("not the words of push's notifications", "words")
      return
    }
    state.words = args.words
    invoke.resolve()
  }

  /** What this build and phone allow, and what this device keeps. Never the token or a key. */
  @Command
  fun state(invoke: Invoke) {
    invoke.resolve(
      JSObject()
        .put("configured", PushFirebase.configured)
        .put("playServices", PushFirebase.playServices(activity))
        .put("enabled", state.enabled)
        .put("tokenChanged", state.tokenChanged)
        .put("keys", PushKeys.read(activity)?.also { it.wipe() } != null)
        .put("timeZone", TimeZone.getDefault().id),
    )
  }

  /** The token and a new push key for [PushEnableArgs.device], once the person turned push on. */
  @Command
  fun enable(invoke: Invoke) {
    val args = invoke.parseArgs(PushEnableArgs::class.java)
    if (!DEVICE.matches(args.device)) {
      invoke.reject("not a device id", "device")
      return
    }
    if (!PushFirebase.configured) {
      invoke.reject("this build has no Firebase app", "configured")
      return
    }
    if (!PushFirebase.playServices(activity)) {
      invoke.reject("Google Play services is not available", "play_services")
      return
    }
    try {
      PushFirebase.ensure(activity)
      FirebaseMessaging.getInstance().token.addOnCompleteListener { task ->
        val token = if (task.isSuccessful) task.result else null
        if (token.isNullOrEmpty()) {
          // The reason's class only: Firebase's messages can carry identifiers.
          invoke.reject(task.exception?.javaClass?.simpleName ?: "no token", "token")
          return@addOnCompleteListener
        }
        val key = ByteArray(PushSeal.KEY_BYTES).also { SecureRandom().nextBytes(it) }
        try {
          PushKeys.write(activity, args.device, key)
          state.enabled = true
          state.tokenChanged = false
          invoke.resolve(
            JSObject()
              .put("token", token)
              .put("key", PushSeal.hex(key))
              .put("timeZone", TimeZone.getDefault().id),
          )
        } catch (error: Exception) {
          invoke.reject(error.javaClass.simpleName, "keys")
        } finally {
          key.fill(0)
        }
      }
    } catch (error: Exception) {
      invoke.reject(error.javaClass.simpleName, "token")
    }
  }

  /** Push turned off: the keys and the choice go here, then Firebase deletes the token. */
  @Command
  fun disable(invoke: Invoke) {
    state.reset()
    PushKeys.clear(activity)
    if (!PushFirebase.configured || !PushFirebase.playServices(activity)) {
      invoke.resolve(JSObject().put("tokenDeleted", false))
      return
    }
    try {
      PushFirebase.ensure(activity)
      FirebaseMessaging.getInstance().deleteToken().addOnCompleteListener { task ->
        invoke.resolve(JSObject().put("tokenDeleted", task.isSuccessful))
      }
    } catch (_: Exception) {
      invoke.resolve(JSObject().put("tokenDeleted", false))
    }
  }
}
