package io.github.eflat4617.ohmyrhythm

import android.app.Activity
import android.view.View
import android.webkit.WebView
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.ScriptHandler
import androidx.webkit.WebViewCompat
import androidx.webkit.WebViewFeature
import java.util.Locale
import kotlin.math.max

/**
 * Hands the page the window's insets (PHASE6-PLAN R5, docs/ANDROID.md "Insets").
 *
 * The activity draws edge to edge (MainActivity), and the WebView reports no bottom
 * safe-area inset: env(safe-area-inset-bottom) is 0 with gesture and with button
 * navigation, so the phone shell's tabs sat under the navigation bar. This reads the
 * system bars' and the display cutout's insets whenever they change (rotation, the
 * navigation mode, the keyboard) and sets them on <html> in CSS pixels as
 * --android-inset-top, -right, -bottom and -left, which src/app.css uses before env().
 *
 * The keyboard does not resize an edge-to-edge window, so the content frame's bottom
 * padding follows it instead: the WebView ends at the keyboard's top edge, as it did with
 * adjustResize, and scrolls the focused field into view. While the keyboard is up the
 * bottom inset is what it leaves of the bars (none), and --android-keyboard is its height.
 *
 * Each change runs in the page at once and, for a later load of the page, as a
 * document-start script limited to the app's own origin.
 */
internal class SystemInsets private constructor(private val webView: WebView) {
    private var startScript: ScriptHandler? = null
    private var published: String? = null

    private fun apply(frame: View, insets: WindowInsetsCompat) {
        val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
        val keyboard = if (insets.isVisible(WindowInsetsCompat.Type.ime())) {
            insets.getInsets(WindowInsetsCompat.Type.ime()).bottom
        } else {
            0
        }
        if (frame.paddingBottom != keyboard) frame.setPadding(0, 0, 0, keyboard)
        val density = webView.resources.displayMetrics.density
        val css = { px: Int -> String.format(Locale.ROOT, "%.2fpx", px / density) }
        val values = listOf(
            "--android-inset-top" to css(bars.top),
            "--android-inset-right" to css(bars.right),
            "--android-inset-bottom" to css(max(0, bars.bottom - keyboard)),
            "--android-inset-left" to css(bars.left),
            "--android-keyboard" to css(keyboard),
        ).joinToString(",") { (name, value) -> "\"$name\":\"$value\"" }
        val script = "(function(){var v={$values};function set(){var r=document.documentElement;if(!r)return false;" +
            "for(var k in v)r.style.setProperty(k,v[k]);return true}" +
            "if(!set())document.addEventListener('DOMContentLoaded',set,{once:true})})()"
        if (script == published) return
        published = script
        webView.evaluateJavascript(script, null)
        if (WebViewFeature.isFeatureSupported(WebViewFeature.DOCUMENT_START_SCRIPT)) {
            startScript?.remove()
            startScript = WebViewCompat.addDocumentStartJavaScript(webView, script, ORIGINS)
        }
    }

    companion object {
        // The page's origin on Android (Tauri serves the frontend from tauri.localhost).
        private val ORIGINS = setOf("http://tauri.localhost", "https://tauri.localhost")

        /** Follows the activity's insets for its WebView. The insets pass on unchanged. */
        fun attach(activity: Activity, webView: WebView) {
            val frame = activity.findViewById<View>(android.R.id.content)
            val follower = SystemInsets(webView)
            ViewCompat.setOnApplyWindowInsetsListener(frame) { view, insets ->
                follower.apply(view, insets)
                insets
            }
            ViewCompat.requestApplyInsets(frame)
        }
    }
}
