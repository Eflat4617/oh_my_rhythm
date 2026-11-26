package io.github.eflat4617.ohmyrhythm

import android.content.res.Configuration
import android.os.Bundle
import android.webkit.WebView
import androidx.activity.enableEdgeToEdge
import kotlin.math.roundToInt

class MainActivity : TauriActivity() {
  private var webView: WebView? = null
  private var createdFontScale = 1f
  private var createdTextZoom = 100

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
  }

  // Edge to edge, the page gets the insets from here (SystemInsets.kt).
  override fun onWebViewCreate(webView: WebView) {
    SystemInsets.attach(this, webView)
    this.webView = webView
    createdFontScale = resources.configuration.fontScale
    createdTextZoom = webView.settings.textZoom
  }

  // 백그라운드 계속 실행 (BackgroundService): Android 15+ stops it after six hours in the background
  // in a day and resets that when the app is in front, so it starts again here when it is on.
  override fun onResume() {
    super.onResume()
    BackgroundService.resume(this)
  }

  // Tauri's back handling ends here when the page closes nothing (its AppPlugin, WryActivity).
  // Finishing the activity ends the app's process, and the Rust loop with it, so while
  // 백그라운드 계속 실행 runs the app goes behind the others instead, as the home button does.
  @Deprecated("Tauri calls it when the page leaves the back press to Android")
  override fun onBackPressed() {
    if (BackgroundService.running) {
      moveTaskToBack(true)
    } else {
      @Suppress("DEPRECATION")
      super.onBackPressed()
    }
  }

  // The activity takes configuration changes itself (AndroidManifest.xml), so the page lives on.
  // The WebView reads the system font size only when it is made: a later change scales its text
  // zoom from there, as a new WebView would (docs/ANDROID.md "Configuration changes").
  override fun onConfigurationChanged(newConfig: Configuration) {
    super.onConfigurationChanged(newConfig)
    val view = webView ?: return
    if (createdFontScale > 0f) {
      view.settings.textZoom = (createdTextZoom * newConfig.fontScale / createdFontScale).roundToInt()
    }
  }
}
