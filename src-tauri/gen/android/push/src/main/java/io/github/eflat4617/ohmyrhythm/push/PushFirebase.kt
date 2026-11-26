package io.github.eflat4617.ohmyrhythm.push

import android.content.Context
import android.content.pm.PackageManager
import com.google.firebase.FirebaseApp
import com.google.firebase.FirebaseOptions

/**
 * Firebase from this build's values (push/build.gradle.kts), in place of the google-services plugin
 * and its resources; the manifest removes Firebase's own start-up provider. It is made only when
 * push is used: a push arriving (PushService) or the bridge's commands.
 */
internal object PushFirebase {
  /** Whether the build carries the Firebase app's values (settings.gradle checks their form). */
  val configured: Boolean
    get() = BuildConfig.FIREBASE_PROJECT_ID.isNotEmpty() && BuildConfig.FIREBASE_APP_ID.isNotEmpty() &&
      BuildConfig.FIREBASE_API_KEY.isNotEmpty() && BuildConfig.FIREBASE_SENDER_ID.isNotEmpty()

  /**
   * Whether Google Play services, which delivers FCM, is on the phone and turned on (the manifest's
   * `<queries>` lets the app see it). Its client libraries are FCM's runtime, not the app's API.
   */
  fun playServices(context: Context): Boolean = try {
    context.packageManager.getApplicationInfo("com.google.android.gms", 0).enabled
  } catch (_: PackageManager.NameNotFoundException) {
    false
  }

  @Synchronized
  fun ensure(context: Context): FirebaseApp {
    val application = context.applicationContext
    FirebaseApp.getApps(application).firstOrNull { it.name == FirebaseApp.DEFAULT_APP_NAME }?.let { return it }
    // The .validation package may be an app of its own in the Firebase project.
    val validation = application.packageName.endsWith(".validation") && BuildConfig.FIREBASE_VALIDATION_APP_ID.isNotEmpty()
    val options = FirebaseOptions.Builder()
      .setProjectId(BuildConfig.FIREBASE_PROJECT_ID)
      .setApplicationId(if (validation) BuildConfig.FIREBASE_VALIDATION_APP_ID else BuildConfig.FIREBASE_APP_ID)
      .setApiKey(BuildConfig.FIREBASE_API_KEY)
      .setGcmSenderId(BuildConfig.FIREBASE_SENDER_ID)
      .build()
    return FirebaseApp.initializeApp(application, options)
  }
}
