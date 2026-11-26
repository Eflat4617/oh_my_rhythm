package io.github.eflat4617.ohmyrhythm.push

import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage

/**
 * Firebase Cloud Messaging's entry into the app (PHASE8-PLAN §2.6, DECISIONS D88): a data message
 * from the account's server, sealed for this phone ([PushInbox]), or a new token. It may run in a
 * process FCM started without the activity, so without Rust: everything it does is Kotlin.
 */
class PushService : FirebaseMessagingService() {
  override fun onCreate() {
    PushFirebase.ensure(this)
    super.onCreate()
  }

  override fun onMessageReceived(message: RemoteMessage) {
    PushInbox.receive(applicationContext, message.data)
  }

  override fun onNewToken(token: String) {
    // The token itself is Firebase's to keep; the app asks for it when it registers again.
    PushInbox.tokenChanged(applicationContext)
  }

  override fun onDeletedMessages() {
    // FCM dropped pushes it held too long: a sync round brings what they announced.
    PushPlugin.deliver(PushPayload.SYNC)
  }
}
