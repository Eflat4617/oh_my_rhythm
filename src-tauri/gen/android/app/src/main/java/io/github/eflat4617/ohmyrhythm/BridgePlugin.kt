package io.github.eflat4617.ohmyrhythm

import android.app.Activity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import android.provider.OpenableColumns
import android.provider.Settings
import androidx.activity.result.ActivityResult
import androidx.core.content.FileProvider
import app.tauri.annotation.ActivityCallback
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.io.File
import java.io.IOException
import java.util.concurrent.Executors

@InvokeArg
class CreateDocumentArgs {
  lateinit var path: String
  lateinit var name: String
  lateinit var mime: String
}

@InvokeArg
class OpenDocumentArgs {
  lateinit var directory: String
}

@InvokeArg
class ViewFileArgs {
  lateinit var path: String
  lateinit var mime: String
  lateinit var title: String
}

@InvokeArg
class OpenUrlArgs {
  lateinit var url: String
}

@InvokeArg
class BackgroundArgs {
  var enabled: Boolean = false
  var title: String? = null
  var text: String? = null
  var channelName: String? = null
  var channelDescription: String? = null
}

@InvokeArg
class SettingsArgs {
  lateinit var target: String
}

/**
 * The phone's document picker and attachment viewer (PHASE6-PLAN §2.6), driven from Rust
 * (src-tauri/src/files_android.rs); the page never calls it. Every path it is given lies in the
 * app's cache under rhythm-files/, and it checks that again here. Copies run off the main thread.
 * It also turns 백그라운드 계속 실행 on and off ([BackgroundService], src-tauri/src/background_android.rs)
 * and opens the app's pages of Android's settings.
 */
@TauriPlugin
class BridgePlugin(private val activity: Activity) : Plugin(activity) {
  private val copies = Executors.newSingleThreadExecutor()

  private val root: File get() = File(activity.cacheDir, "rhythm-files").canonicalFile

  private fun folder(part: String): File = File(root, part).canonicalFile

  /** [path] as an existing file inside rhythm-files/[part]/, or null. */
  private fun inside(path: String, part: String): File? {
    val file = File(path).canonicalFile
    val parent = folder(part)
    return if (file.path.startsWith(parent.path + File.separator) && file.isFile) file else null
  }

  private fun displayName(uri: Uri): Pair<String?, Long?> = try {
    activity.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE), null, null, null)
      ?.use { cursor ->
        if (!cursor.moveToFirst()) null to null
        else (if (cursor.isNull(0)) null else cursor.getString(0)) to (if (cursor.isNull(1)) null else cursor.getLong(1))
      } ?: (null to null)
  } catch (_: Exception) {
    null to null
  }

  /** Where the bridge works: rhythm-files/ in the app's private cache, never external storage. */
  @Command
  fun cacheFolder(invoke: Invoke) {
    invoke.resolve(JSObject().put("path", root.path))
  }

  /** A file the app made in rhythm-files/export/, saved where the person picks (ACTION_CREATE_DOCUMENT). */
  @Command
  fun createDocument(invoke: Invoke) {
    val args = invoke.parseArgs(CreateDocumentArgs::class.java)
    if (inside(args.path, "export") == null) {
      invoke.reject("not an export of the app", "path")
      return
    }
    val intent = Intent(Intent.ACTION_CREATE_DOCUMENT)
      .addCategory(Intent.CATEGORY_OPENABLE)
      .setType(args.mime)
      .putExtra(Intent.EXTRA_TITLE, args.name)
    startActivityForResult(invoke, intent, "documentCreated")
  }

  @ActivityCallback
  fun documentCreated(invoke: Invoke, result: ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != Activity.RESULT_OK || uri == null) {
      invoke.resolve(JSObject().put("saved", false))
      return
    }
    val args = invoke.parseArgs(CreateDocumentArgs::class.java)
    copies.execute {
      try {
        val source = inside(args.path, "export") ?: throw IOException("the export is gone")
        val out = activity.contentResolver.openOutputStream(uri, "w") ?: throw IOException("no output stream")
        out.use { stream -> source.inputStream().use { it.copyTo(stream, 128 * 1024) } }
        invoke.resolve(JSObject().put("saved", true).put("name", displayName(uri).first ?: args.name))
      } catch (error: Exception) {
        // A partly written document is not left behind under the name the person gave.
        try {
          DocumentsContract.deleteDocument(activity.contentResolver, uri)
        } catch (_: Exception) {
        }
        invoke.reject(error.toString(), "copy")
      }
    }
  }

  /** A document the person picks (ACTION_OPEN_DOCUMENT), copied into the empty rhythm-files/import/ folder Rust made. */
  @Command
  fun openDocument(invoke: Invoke) {
    val args = invoke.parseArgs(OpenDocumentArgs::class.java)
    val directory = File(args.directory).canonicalFile
    if (!directory.path.startsWith(folder("import").path + File.separator) || !directory.isDirectory) {
      invoke.reject("not an import folder of the app", "path")
      return
    }
    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT)
      .addCategory(Intent.CATEGORY_OPENABLE)
      .setType("*/*")
    startActivityForResult(invoke, intent, "documentOpened")
  }

  @ActivityCallback
  fun documentOpened(invoke: Invoke, result: ActivityResult) {
    val uri = result.data?.data
    if (result.resultCode != Activity.RESULT_OK || uri == null) {
      invoke.resolve(JSObject())
      return
    }
    val args = invoke.parseArgs(OpenDocumentArgs::class.java)
    copies.execute {
      val directory = File(args.directory).canonicalFile
      val partial = File(directory, "picked.part")
      val target = File(directory, "picked")
      try {
        val (name, size) = displayName(uri)
        // What the copy needs and some room to restore it with (Rust checks the space a restore needs).
        if (size != null && size > directory.usableSpace - 256L * 1024 * 1024) {
          invoke.reject("not enough space", "space")
          return@execute
        }
        val input = activity.contentResolver.openInputStream(uri) ?: throw IOException("no input stream")
        val copied = input.use { stream -> partial.outputStream().use { stream.copyTo(it, 128 * 1024) } }
        if (!partial.renameTo(target)) throw IOException("rename")
        invoke.resolve(JSObject().put("path", target.path).put("name", name).put("bytes", copied))
      } catch (error: Exception) {
        partial.delete()
        target.delete()
        val full = error is IOException && error.message?.contains("ENOSPC") == true
        invoke.reject(error.toString(), if (full) "space" else "copy")
      }
    }
  }

  /** An attachment Rust copied into rhythm-files/view/, in the app the person picks (never installed or run). */
  @Command
  fun viewFile(invoke: Invoke) {
    val args = invoke.parseArgs(ViewFileArgs::class.java)
    val file = inside(args.path, "view")
    if (file == null) {
      invoke.reject("not a view copy of the app", "path")
      return
    }
    try {
      val uri = FileProvider.getUriForFile(activity, activity.packageName + ".fileprovider", file)
      val intent = Intent(Intent.ACTION_VIEW)
        .setDataAndType(uri, args.mime)
        .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
      activity.startActivity(Intent.createChooser(intent, args.title))
      invoke.resolve()
    } catch (error: Exception) {
      invoke.reject(error.toString(), "view")
    }
  }

  /** 백그라운드 계속 실행: the choice, whether the service runs, why Android stopped it. */
  @Command
  fun background(invoke: Invoke) {
    invoke.resolve(BackgroundService.state(activity))
  }

  /** Turns it on or off after the person pressed the switch (the app is in front). */
  @Command
  fun setBackground(invoke: Invoke) {
    val args = invoke.parseArgs(BackgroundArgs::class.java)
    try {
      BackgroundService.set(activity, args.enabled, args.title, args.text, args.channelName, args.channelDescription)
      invoke.resolve(BackgroundService.state(activity))
    } catch (error: Exception) {
      // ForegroundServiceStartNotAllowedException and the like.
      invoke.reject(error.toString(), "start")
    }
  }

  /**
   * The app's notification settings, or where Android lets it set exact alarms (Android 12+;
   * before, and where that page does not exist, the app's own page). Answers which page opened.
   */
  @Command
  fun openSettings(invoke: Invoke) {
    val args = invoke.parseArgs(SettingsArgs::class.java)
    val name = activity.packageName
    val details = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$name"))
    val wanted = when (args.target) {
      "notifications" -> Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, name)
      "exact_alarms" -> if (android.os.Build.VERSION.SDK_INT >= 31) {
        Intent(Settings.ACTION_REQUEST_SCHEDULE_EXACT_ALARM, Uri.parse("package:$name"))
      } else details
      else -> {
        invoke.reject("not a settings page of the app", "target")
        return
      }
    }
    for ((intent, page) in listOf(wanted to args.target, details to "app")) {
      try {
        activity.startActivity(intent)
        invoke.resolve(JSObject().put("opened", page))
        return
      } catch (_: ActivityNotFoundException) {
      }
    }
    invoke.reject("no settings page", "no_app")
  }

  /** An http(s) link in the browser (archive_open_original; opener's open_url has no Android way). */
  @Command
  fun openUrl(invoke: Invoke) {
    val args = invoke.parseArgs(OpenUrlArgs::class.java)
    val uri = Uri.parse(args.url)
    if (uri.scheme != "https" && uri.scheme != "http") {
      invoke.reject("not an http(s) link", "url")
      return
    }
    try {
      activity.startActivity(Intent(Intent.ACTION_VIEW, uri).addCategory(Intent.CATEGORY_BROWSABLE))
      invoke.resolve()
    } catch (error: ActivityNotFoundException) {
      invoke.reject(error.toString(), "no_app")
    }
  }
}
