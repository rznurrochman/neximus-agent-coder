package id.neximus.agentcoder

import android.Manifest
import android.app.KeyguardManager
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.provider.OpenableColumns
import android.provider.Settings
import android.util.Log
import android.widget.Toast
import androidx.core.app.ActivityCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.core.content.IntentCompat
import androidx.core.content.pm.PackageInfoCompat
import io.flutter.embedding.android.FlutterFragmentActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import org.json.JSONObject
import java.io.File

/**
 * The Flutter app's activity (a FragmentActivity: local_auth's BiometricPrompt needs one) and the "neximus/native"
 * channel of lib/core/native.dart.
 *
 * Dart → Kotlin: ready, deviceName, appVersion, setServer, storedServer, notifyPrefs, setNotifyPrefs, lockPrefs,
 * setLockPrefs, openUrl, shareText, shareDone, notificationSettings, askNotifications, saveToDownloads,
 * clipboardImage, transferNotify, transferCancel, openDownloaded, installApk, setLastAgent.
 * Kotlin → Dart (method "event"): {kind: "notificationTap", target, type, data}, {kind: "share", id, text?, subject?,
 * files: [{name, mime, size, path}]}, {kind: "unpaired"}. Events wait until Dart says `ready` (a cold start from a
 * notification or a share). `neximus://pair` links are read by the app_links plugin, not here.
 *
 * The notification service (NotifyService) follows the server Dart gives with setServer, and runs in the foreground
 * of the app or (setting "background") always.
 *
 * The launcher's ways in (the home-screen widget, the Quick Settings tile, the app icon's shortcuts through
 * ShortcutActivity) start this activity with the same extra as a notification (Notifier.EXTRA_OPEN: "agent:<id>",
 * "view:konsole", "view:vault", "vault-request:<id>", "transfers"), so Dart gets them as `notificationTap` too.
 */
class MainActivity : FlutterFragmentActivity() {
  companion object {
    private const val TAG = "Neximus"
    private const val CHANNEL = "neximus/native"
    private const val HANDLED = "id.neximus.agentcoder.HANDLED"
    private const val NOTIFY_PERMISSION_REQUEST = 7301
  }

  private var channel: MethodChannel? = null
  private val main = Handler(Looper.getMainLooper())
  /** events from before Dart listened */
  private val pending = mutableListOf<Map<String, Any?>>()
  private var dartReady = false
  /** a folder of the phone uploaded whole (its result launcher is registered with the activity) */
  private val folders = FolderPicker(this)

  // ---------- lifecycle ----------

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    Notifier.ensureChannels(this)
    cleanOldShares()
    NotifyService.onRevoked = { main.post { send(mapOf("kind" to "unpaired")) } }
    handleIntent(intent)
  }

  override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
    super.configureFlutterEngine(flutterEngine)
    val ch = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL)
    ch.setMethodCallHandler { call, result ->
      try {
        onCall(call, result)
      } catch (e: Exception) {
        Log.w(TAG, "${call.method}: $e")
        result.error("failed", e.message ?: e.toString(), null)
      }
    }
    channel = ch
  }

  override fun cleanUpFlutterEngine(flutterEngine: FlutterEngine) {
    channel?.setMethodCallHandler(null)
    channel = null
    dartReady = false
    super.cleanUpFlutterEngine(flutterEngine)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    handleIntent(intent)
  }

  override fun onResume() {
    super.onResume()
    NotifyService.appInFront = true
    NotifyService.sync(this)
  }

  override fun onStop() {
    super.onStop()
    NotifyService.appInFront = false
    NotifyService.sync(this)
    // (the user may have started or stopped agents in the app: the widget and tile catch up)
    AgentsStatus.changed(this)
  }

  override fun onDestroy() {
    NotifyService.onRevoked = null
    super.onDestroy()
  }

  // ---------- the channel ----------

  private fun onCall(call: MethodCall, result: MethodChannel.Result) {
    val args = call.arguments as? Map<*, *> ?: emptyMap<String, Any?>()
    fun str(k: String) = (args[k] as? String) ?: ""
    when (call.method) {
      "ready" -> {
        val queued: List<Map<String, Any?>>
        synchronized(pending) {
          dartReady = true
          queued = pending.toList()
          pending.clear()
        }
        for (e in queued) channel?.invokeMethod("event", e)
        result.success(null)
      }
      "deviceName" -> result.success(deviceName())
      // Back on the first page: to the background, as Home (the activity and its state stay)
      "moveToBack" -> result.success(moveTaskToBack(true))
      "appVersion" -> {
        val info = packageManager.getPackageInfo(packageName, 0)
        result.success(hashMapOf("version" to (info.versionName ?: ""), "versionCode" to PackageInfoCompat.getLongVersionCode(info), "sdk" to Build.VERSION.SDK_INT))
      }
      "setServer" -> {
        val url = str("url")
        val token = str("token")
        val before = Prefs.server(this)
        if (url.isEmpty() || token.isEmpty()) {
          Prefs.setServer(this, null)
        } else {
          Prefs.setServer(this, Prefs.Server(url.trimEnd('/'), token, str("deviceId"), deviceName()))
          if (Prefs.notifyEnabled(this)) askNotificationPermission()
        }
        NotifyService.sync(this)
        // (another server, or none: the last agent's shortcut and the widget's list belong to the old one)
        val after = Prefs.server(this)
        if (before?.url != after?.url) {
          if (before != null) Shortcuts.clear(this)
          AgentsStatus.serverChanged(this)
        } else if (before?.token != after?.token) {
          AgentsStatus.changed(this)
        }
        result.success(null)
      }
      // the server the 0.4.x app was paired with (the same SharedPreferences): the update keeps the phone paired
      "storedServer" -> {
        val s = Prefs.server(this)
        result.success(s?.let { hashMapOf("url" to it.url, "token" to it.token, "deviceId" to it.deviceId, "name" to it.deviceName) })
      }
      "notifyPrefs" -> result.success(notifyPrefs())
      "setNotifyPrefs" -> {
        Prefs.setNotifySettings(this, args)
        if (Prefs.notifyEnabled(this) && Prefs.server(this) != null) askNotificationPermission()
        NotifyService.sync(this)
        result.success(notifyPrefs())
      }
      "lockPrefs" -> result.success(lockPrefs())
      "setLockPrefs" -> {
        Prefs.setLockSettings(this, args)
        result.success(lockPrefs())
      }
      "openUrl" -> {
        val url = str("url")
        if (!url.startsWith("https://") && !url.startsWith("http://")) {
          result.error("bad-url", "Only http(s) addresses can be opened.", null)
          return
        }
        try {
          startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
          result.success(true)
        } catch (e: ActivityNotFoundException) {
          Toast.makeText(this, "No browser is installed.", Toast.LENGTH_LONG).show()
          result.success(false)
        }
      }
      // a file the app downloaded into its cache: copied to the phone's Downloads (Android 10+: MediaStore, no
      // permission); "" when it cannot (Android 7–9: the app shares the file instead)
      // a file of the cache copied to Downloads (subdir: a folder in it, e.g. "Neximus/my-agent"); the name it got
      // (Android adds " (1)" to a name in use), or with detail: {name, uri, folder}; "" / null when it failed
      "saveToDownloads" -> {
        val src = File(str("path"))
        val name = str("name").ifEmpty { src.name }.replace('/', '_')
        val mime = str("mime").ifEmpty { mimeOf(name) }
        val detail = args["detail"] == true
        val subdir = str("subdir").split('/').map { it.replace(Regex("[\\\\:*?\"<>|\u0000]"), "_").trim().trim('.') }.filter { it.isNotEmpty() }.joinToString("/")
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q || !src.isFile || !src.canonicalPath.startsWith(cacheDir.canonicalPath)) {
          result.success(if (detail) null else "")
          return
        }
        Thread {
          var saved: Map<String, String>? = null
          try {
            val folder = android.os.Environment.DIRECTORY_DOWNLOADS + if (subdir.isEmpty()) "" else "/$subdir"
            val values = android.content.ContentValues().apply {
              put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, name)
              put(android.provider.MediaStore.MediaColumns.MIME_TYPE, mime)
              put(android.provider.MediaStore.MediaColumns.RELATIVE_PATH, folder)
              put(android.provider.MediaStore.MediaColumns.IS_PENDING, 1)
            }
            val uri = contentResolver.insert(android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
            if (uri != null) {
              contentResolver.openOutputStream(uri)?.use { out -> src.inputStream().use { it.copyTo(out, 256 * 1024) } }
              values.clear()
              values.put(android.provider.MediaStore.MediaColumns.IS_PENDING, 0)
              contentResolver.update(uri, values, null, null)
              var given = name
              contentResolver.query(uri, arrayOf(android.provider.MediaStore.MediaColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) given = c.getString(0) ?: name
              }
              saved = mapOf("name" to given, "uri" to uri.toString(), "folder" to folder, "mime" to mime)
            }
          } catch (e: Exception) {
            Log.e("neximus", "saveToDownloads: $e")
          }
          val out = saved
          Handler(Looper.getMainLooper()).post { result.success(if (detail) out else (out?.get("name") ?: "")) }
        }.start()
      }
      // the notification of a download in the app (lib/core/transfers.dart): progress while it runs (-1: unknown),
      // then done (a tap opens the saved file: uri) or failed (a tap opens the app's Downloads list)
      "transferNotify" -> {
        Notifier.transfer(this, (args["id"] as? Number)?.toInt() ?: 0, str("title"), str("text"), (args["progress"] as? Number)?.toInt() ?: -1, str("state"), str("uri"), str("mime"))
        result.success(true)
      }
      "transferCancel" -> {
        NotificationManagerCompat.from(this).cancel(Notifier.transferId((args["id"] as? Number)?.toInt() ?: 0))
        result.success(true)
      }
      // a file saved to Downloads (its content:// uri) opened in an app of the phone; false when none can
      "pickFolder" -> folders.pick(result)
      "copyContent" -> folders.copy(call.argument<String>("uri") ?: "", call.argument<String>("path") ?: "", result)
      // an APK the app downloaded and checked (lib/core/update.dart, <cache>/updates) to Android's package installer:
      // "started"; "permission" when Android first needs "install unknown apps" allowed for Neximus (its setting is
      // opened; the user taps Install again); "error"
      "installApk" -> {
        val f = File(str("path"))
        val dir = File(cacheDir, "updates")
        if (!f.isFile || !f.name.endsWith(".apk") || !f.canonicalPath.startsWith(dir.canonicalPath + File.separator)) {
          result.success("error")
          return
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O && !packageManager.canRequestPackageInstalls()) {
          try {
            startActivity(Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES, Uri.parse("package:$packageName")))
          } catch (e: ActivityNotFoundException) {
            Log.e("neximus", "installApk: $e")
          }
          result.success("permission")
          return
        }
        try {
          val uri = FileProvider.getUriForFile(this, "$packageName.updates", f)
          val view = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, "application/vnd.android.package-archive")
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
          startActivity(view)
          result.success("started")
        } catch (e: Exception) {
          Log.e("neximus", "installApk: $e")
          result.success("error")
        }
      }
      "openDownloaded" -> {
        val view = Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse(str("uri")), str("mime").ifEmpty { "*/*" }).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        result.success(try { startActivity(Intent.createChooser(view, null)); true } catch (e: ActivityNotFoundException) { false })
      }
      // the image on the clipboard (a copied screenshot or picture), copied into the cache: {path, mime}, or null
      // when the clipboard holds no image (Flutter's Clipboard reads only text)
      "clipboardImage" -> {
        val cm = getSystemService(android.content.ClipboardManager::class.java)
        val clip = try { cm?.primaryClip } catch (e: Exception) { null }
        var uri: Uri? = null
        var mime = ""
        if (clip != null) {
          for (i in 0 until clip.itemCount) {
            val u = clip.getItemAt(i).uri ?: continue
            val t = try { contentResolver.getType(u) } catch (e: Exception) { null } ?: ""
            if (t.startsWith("image/")) { uri = u; mime = t; break }
          }
        }
        if (uri == null) {
          result.success(null)
          return
        }
        val src = uri
        Thread {
          val out = try {
            val dir = File(cacheDir, "paste").apply { mkdirs() }
            dir.listFiles()?.forEach { it.delete() }
            val ext = android.webkit.MimeTypeMap.getSingleton().getExtensionFromMimeType(mime) ?: "png"
            val f = File(dir, "clipboard-${System.currentTimeMillis()}.$ext")
            contentResolver.openInputStream(src)?.use { input -> f.outputStream().use { input.copyTo(it, 256 * 1024) } }
            if (f.length() > 0) mapOf("path" to f.path, "mime" to mime) else null
          } catch (e: Exception) {
            Log.e("neximus", "clipboardImage: $e")
            null
          }
          Handler(Looper.getMainLooper()).post { result.success(out) }
        }.start()
      }
      "shareText" -> {
        val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, str("text"))
        if (str("subject").isNotEmpty()) send.putExtra(Intent.EXTRA_SUBJECT, str("subject"))
        startActivity(Intent.createChooser(send, str("title").ifEmpty { "Share" }))
        result.success(null)
      }
      // a share was sent (or discarded): its copies in the cache go
      "shareDone" -> {
        val id = str("id")
        if (id.isNotEmpty() && !id.contains('/') && !id.contains("..")) File(shareRoot(), id).deleteRecursively()
        result.success(null)
      }
      "notificationSettings" -> {
        val i = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
          Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS).putExtra(Settings.EXTRA_APP_PACKAGE, packageName)
        } else {
          Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName"))
        }
        try {
          startActivity(i.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
        } catch (e: ActivityNotFoundException) {
          startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:$packageName")))
        }
        result.success(null)
      }
      // the agent page was opened: the app icon's dynamic shortcut opens it again ("" id: removed)
      "setLastAgent" -> {
        val id = str("id")
        if (id.isEmpty()) Shortcuts.clear(this) else Shortcuts.setLastAgent(this, id, str("name").ifEmpty { id })
        result.success(true)
      }
      "askNotifications" -> {
        askNotificationPermission()
        result.success(NotificationManagerCompat.from(this).areNotificationsEnabled())
      }
      else -> result.notImplemented()
    }
  }

  private fun notifyPrefs(): HashMap<String, Any> =
    Prefs.notifySettings(this).apply { put("permission", NotificationManagerCompat.from(this@MainActivity).areNotificationsEnabled()) }

  /** `available`: the phone has a screen lock (PIN, pattern, password, fingerprint or face): the app lock can work. */
  private fun lockPrefs(): HashMap<String, Any> {
    val km = getSystemService(KeyguardManager::class.java)
    return Prefs.lockSettings(this).apply { put("available", km?.isDeviceSecure == true) }
  }

  private fun deviceName(): String {
    val m = Build.MODEL ?: ""
    val maker = (Build.MANUFACTURER ?: "").replaceFirstChar { it.uppercase() }
    return (if (m.startsWith(maker, ignoreCase = true)) m else "$maker $m").trim().ifEmpty { "Android phone" }
  }

  // ---------- events to Dart ----------

  /** Tells Dart (main thread); kept until it says `ready`. */
  private fun send(event: Map<String, Any?>) {
    synchronized(pending) {
      if (!dartReady || channel == null) {
        pending.add(event)
        return
      }
    }
    channel?.invokeMethod("event", event)
  }

  private fun handleIntent(intent: Intent?) {
    if (intent == null || intent.getBooleanExtra(HANDLED, false)) return
    when (intent.action) {
      Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> {
        intent.putExtra(HANDLED, true)
        val copy = Intent(intent)
        // (the copy of big files is not done on the main thread)
        Thread {
          try {
            val share = readShare(copy)
            main.post { send(share) }
          } catch (e: Exception) {
            Log.w(TAG, "share: $e")
            main.post { Toast.makeText(this, "Neximus could not read what was shared.", Toast.LENGTH_LONG).show() }
          }
        }.start()
      }
      else -> {
        val target = intent.getStringExtra(Notifier.EXTRA_OPEN) ?: return
        intent.putExtra(HANDLED, true)
        val data = try { jsonToMap(JSONObject(intent.getStringExtra(Notifier.EXTRA_DATA) ?: "{}")) } catch (e: Exception) { emptyMap<String, Any?>() }
        send(mapOf("kind" to "notificationTap", "target" to target, "type" to (intent.getStringExtra(Notifier.EXTRA_KIND) ?: ""), "data" to data))
      }
    }
  }

  private fun jsonToMap(o: JSONObject): Map<String, Any?> {
    val m = HashMap<String, Any?>()
    for (k in o.keys()) {
      val v = o.opt(k)
      m[k] = when (v) {
        is JSONObject -> jsonToMap(v)
        JSONObject.NULL -> null
        is String, is Boolean, is Int, is Long, is Double -> v
        else -> v?.toString()
      }
    }
    return m
  }

  // ---------- share target ----------

  private fun shareRoot() = File(cacheDir, "share")

  /** Shares older than a day were never finished: their copies go. */
  private fun cleanOldShares() {
    val old = System.currentTimeMillis() - 24L * 3600 * 1000
    shareRoot().listFiles()?.filter { it.lastModified() < old }?.forEach { it.deleteRecursively() }
  }

  /** Copies what another app shared into the app's cache: `{kind: share, id, text?, subject?, files: [{name, mime,
   *  size, path}]}` (Dart reads the files by path and calls shareDone). */
  private fun readShare(intent: Intent): Map<String, Any?> {
    val id = java.lang.Long.toHexString(System.currentTimeMillis()) + java.lang.Integer.toHexString((Math.random() * 0xffff).toInt())
    val dir = File(shareRoot(), id)
    val uris = LinkedHashSet<Uri>()
    if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
      IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { uris.addAll(it) }
    } else {
      IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { uris.add(it) }
    }
    intent.clipData?.let { clip -> for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let { uris.add(it) } }
    val files = ArrayList<Map<String, Any?>>()
    for ((i, uri) in uris.withIndex()) {
      var name = "file-${i + 1}"
      contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
        if (c.moveToFirst()) c.getString(0)?.takeIf { it.isNotBlank() }?.let { name = it }
      }
      name = name.replace(Regex("[/\\\\\\u0000]"), "_")
      val mime = contentResolver.getType(uri) ?: intent.type ?: "application/octet-stream"
      dir.mkdirs()
      val out = File(dir, i.toString())
      val size = contentResolver.openInputStream(uri)?.use { input -> out.outputStream().use { input.copyTo(it, 64 * 1024) } } ?: continue
      files.add(hashMapOf("name" to name, "mime" to mime, "size" to size, "path" to out.absolutePath))
    }
    val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
    val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)
    val share = hashMapOf<String, Any?>("kind" to "share", "id" to id, "files" to files)
    if (!text.isNullOrEmpty()) share["text"] = text
    if (!subject.isNullOrEmpty()) share["subject"] = subject
    return share
  }

  // ---------- notifications permission ----------

  private fun askNotificationPermission() {
    if (Build.VERSION.SDK_INT < 33) return
    if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
    main.post { ActivityCompat.requestPermissions(this, arrayOf(Manifest.permission.POST_NOTIFICATIONS), NOTIFY_PERMISSION_REQUEST) }
  }

  @Deprecated("Deprecated in Java")
  override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
    super.onRequestPermissionsResult(requestCode, permissions, grantResults)
    // (granted: the service's ongoing notification and the events can show now)
    if (requestCode == NOTIFY_PERMISSION_REQUEST) NotifyService.sync(this)
  }

  /** The type of a file by its name, for Downloads and "open with" (application/octet-stream when unknown). */
  private fun mimeOf(name: String): String {
    val ext = name.substringAfterLast('.', "").lowercase()
    return android.webkit.MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)
      ?: when (ext) { "patch", "diff" -> "text/x-diff"; "md" -> "text/markdown"; "apk" -> "application/vnd.android.package-archive"; else -> "application/octet-stream" }
  }
}
