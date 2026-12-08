package id.neximus.agentcoder.app

import android.Manifest
import android.app.NativeActivity
import android.content.ActivityNotFoundException
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.provider.OpenableColumns
import android.util.Log
import android.widget.Toast
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.core.content.IntentCompat
import id.neximus.agentcoder.plugin.Biometric
import id.neximus.agentcoder.plugin.Notifier
import id.neximus.agentcoder.plugin.NotifyService
import id.neximus.agentcoder.plugin.Prefs
import org.json.JSONArray
import org.json.JSONObject
import java.io.File

/**
 * The native app's activity (docs/mobile-port.md): Raven draws the desktop program (libneximus.so) on its surface.
 *
 * The program talks to the phone through two calls: `call(method, json)` (the program asks; mobile/android_entry.c
 * calls it from any thread) and `nativeEvent(json)` (the phone tells the program: a scanned QR, a pairing link, what
 * another app shared, a notification tapped, the lock prompt's answer). The app lock and the notifications service
 * work here on their own, without the program.
 */
class NeximusActivity : NativeActivity() {
  companion object {
    private const val TAG = "Neximus"
    private const val HANDLED = "id.neximus.agentcoder.HANDLED"
    private const val NOTIFY_PERMISSION_REQUEST = 7301

    @Volatile var current: NeximusActivity? = null
    private val pending = mutableListOf<String>()
    @Volatile private var nativeReady = false
    private val main = Handler(Looper.getMainLooper())

    /** Registered by the native side (RegisterNatives in mobile/android_entry.c). */
    @JvmStatic external fun nativeEvent(json: String)

    /** Tells the program; kept until it listens (a cold start from a link, a share or a notification). */
    fun send(event: String, data: JSONObject) {
      val e = JSONObject().put("event", event).put("data", data).toString()
      synchronized(pending) {
        if (!nativeReady) {
          pending.add(e)
          return
        }
      }
      try {
        nativeEvent(e)
      } catch (t: Throwable) {
        Log.e(TAG, "event $event: $t")
      }
    }

    private fun ok(v: JSONObject = JSONObject()) = JSONObject().put("ok", v).toString()
    private fun err(msg: String) = JSONObject().put("err", msg).toString()

    /** The program asks (any thread). Answers `{ok}` or `{err}`. */
    @JvmStatic
    fun call(method: String, json: String): String {
      val a = current ?: return err("the app is not shown")
      val args = try { JSONObject(json) } catch (e: Exception) { JSONObject() }
      return try {
        when (method) {
          "ready" -> {
            val queued: List<String>
            synchronized(pending) {
              nativeReady = true
              queued = pending.toList()
              pending.clear()
            }
            for (e in queued) nativeEvent(e)
            ok()
          }
          "deviceInfo" -> {
            val info = a.packageManager.getPackageInfo(a.packageName, 0)
            ok(JSONObject().put("name", deviceName()).put("sdk", Build.VERSION.SDK_INT).put("version", info.versionName ?: "").put("versionCode", info.longVersionCode))
          }
          "scanQr" -> {
            main.post { a.startActivity(Intent(a, ScanActivity::class.java)) }
            ok()
          }
          "configure" -> {
            val url = args.optString("url")
            if (url.isEmpty()) Prefs.setServer(a, null)
            else Prefs.setServer(a, Prefs.Server(url, args.optString("token"), args.optString("deviceId"), args.optString("deviceName")))
            NotifyService.sync(a)
            if (url.isNotEmpty()) main.post { a.askNotificationPermission() }
            ok()
          }
          "getNotifySettings" -> ok(Prefs.notifySettings(a))
          "setNotifySettings" -> {
            Prefs.setNotifySettings(a, args)
            NotifyService.sync(a)
            ok()
          }
          "getLockSettings" -> ok(Prefs.lockSettings(a).put("available", Biometric.available(a)))
          "setLockSettings" -> {
            Prefs.setLockSettings(a, args)
            ok()
          }
          "biometric" -> {
            // the answer comes as the event "biometric" {ok, error}
            main.post { a.startActivity(Intent(a, LockActivity::class.java).putExtra(LockActivity.EXTRA_REASON, args.optString("reason", "Confirm it is you")).putExtra(LockActivity.EXTRA_ANSWER, true)) }
            ok()
          }
          "openUrl" -> {
            val url = args.optString("url")
            if (!url.startsWith("https://") && !url.startsWith("http://")) return err("Only http(s) addresses can be opened.")
            main.post {
              try {
                a.startActivity(Intent(Intent.ACTION_VIEW, Uri.parse(url)).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK))
              } catch (e: ActivityNotFoundException) {
                Toast.makeText(a, "No browser is installed.", Toast.LENGTH_LONG).show()
              }
            }
            ok()
          }
          "shareText" -> {
            main.post {
              val send = Intent(Intent.ACTION_SEND).setType("text/plain").putExtra(Intent.EXTRA_TEXT, args.optString("text"))
              a.startActivity(Intent.createChooser(send, args.optString("title", "Share")))
            }
            ok()
          }
          "toast" -> {
            main.post { Toast.makeText(a, args.optString("text"), if (args.optBoolean("long")) Toast.LENGTH_LONG else Toast.LENGTH_SHORT).show() }
            ok()
          }
          "vibrate" -> {
            val v = a.getSystemService(Vibrator::class.java)
            v?.vibrate(VibrationEffect.createOneShot(args.optLong("ms", 30), VibrationEffect.DEFAULT_AMPLITUDE))
            ok()
          }
          "restart" -> {
            // another server: the program starts again from the beginning (its environment, store and daemon)
            main.post {
              val launch = a.packageManager.getLaunchIntentForPackage(a.packageName)
              if (launch != null) {
                launch.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK)
                a.startActivity(launch)
              }
              Runtime.getRuntime().exit(0)
            }
            ok()
          }
          "finish" -> {
            main.post { a.moveTaskToBack(true) }
            ok()
          }
          else -> err("unknown call $method")
        }
      } catch (e: Exception) {
        err(e.toString())
      }
    }

    private fun deviceName(): String {
      val m = Build.MODEL ?: ""
      val maker = (Build.MANUFACTURER ?: "").replaceFirstChar { it.uppercase() }
      return if (m.startsWith(maker, ignoreCase = true)) m else "$maker $m".trim()
    }
  }

  private var stoppedAt = 0L

  override fun onCreate(savedInstanceState: Bundle?) {
    current = this
    super.onCreate(savedInstanceState)
    id.neximus.agentcoder.plugin.Notifier.ensureChannels(this)
    cleanOldShares()
    NotifyService.appInFront = true
    NotifyService.sync(this)
    handleIntent(intent)
    if (Prefs.appLock(this)) lock()
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    handleIntent(intent)
  }

  override fun onResume() {
    super.onResume()
    current = this
    NotifyService.appInFront = true
    NotifyService.sync(this)
    if (stoppedAt > 0 && Prefs.appLock(this) && System.currentTimeMillis() - stoppedAt >= Prefs.lockAfterSeconds(this) * 1000L) lock()
    stoppedAt = 0
    send("resume", JSONObject())
  }

  override fun onStop() {
    super.onStop()
    // (a lock prompt pauses this activity without stopping it: only leaving the app counts)
    stoppedAt = System.currentTimeMillis()
    NotifyService.appInFront = false
    NotifyService.sync(this)
    send("stop", JSONObject())
  }

  override fun onDestroy() {
    if (current === this) current = null
    super.onDestroy()
  }

  /** The app lock: the prompt covers the app until it is answered (no answer: the app goes to the background). */
  private fun lock() {
    if (!Biometric.available(this)) return
    startActivity(Intent(this, LockActivity::class.java).putExtra(LockActivity.EXTRA_REASON, "Unlock Neximus"))
  }

  private fun handleIntent(intent: Intent?) {
    if (intent == null || intent.getBooleanExtra(HANDLED, false)) return
    when (intent.action) {
      Intent.ACTION_VIEW -> {
        val data = intent.data ?: return
        intent.putExtra(HANDLED, true)
        if (data.scheme == "neximus" && data.host == "pair") send("link", JSONObject().put("url", data.toString()))
      }
      Intent.ACTION_SEND, Intent.ACTION_SEND_MULTIPLE -> {
        intent.putExtra(HANDLED, true)
        val copy = Intent(intent)
        Thread {
          try {
            send("share", readShare(copy))
          } catch (e: Exception) {
            Log.w(TAG, "share: $e")
            runOnUiThread { Toast.makeText(this, "Neximus could not read what was shared.", Toast.LENGTH_LONG).show() }
          }
        }.start()
      }
      else -> {
        val target = intent.getStringExtra(Notifier.EXTRA_OPEN) ?: return
        intent.putExtra(HANDLED, true)
        send("open", JSONObject().put("target", target))
      }
    }
  }

  // ---------- share target ----------

  private fun shareRoot() = File(cacheDir, "share")

  /** Shares older than a day were never finished: their copies go. */
  private fun cleanOldShares() {
    val old = System.currentTimeMillis() - 24L * 3600 * 1000
    shareRoot().listFiles()?.filter { it.lastModified() < old }?.forEach { it.deleteRecursively() }
  }

  /** Copies what another app shared into the app's cache: `{id, text?, subject?, files: [{name, mime, size, path}]}`. */
  private fun readShare(intent: Intent): JSONObject {
    val id = java.lang.Long.toHexString(System.currentTimeMillis()) + java.lang.Integer.toHexString((Math.random() * 0xffff).toInt())
    val dir = File(shareRoot(), id)
    val uris = LinkedHashSet<Uri>()
    if (intent.action == Intent.ACTION_SEND_MULTIPLE) {
      IntentCompat.getParcelableArrayListExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { uris.addAll(it) }
    } else {
      IntentCompat.getParcelableExtra(intent, Intent.EXTRA_STREAM, Uri::class.java)?.let { uris.add(it) }
    }
    intent.clipData?.let { clip -> for (i in 0 until clip.itemCount) clip.getItemAt(i).uri?.let { uris.add(it) } }
    val files = JSONArray()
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
      files.put(JSONObject().put("name", name).put("mime", mime).put("size", size).put("path", out.absolutePath))
    }
    val text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT)?.toString()
    val subject = intent.getStringExtra(Intent.EXTRA_SUBJECT)
    val share = JSONObject().put("id", id).put("files", files)
    if (!text.isNullOrEmpty()) share.put("text", text)
    if (!subject.isNullOrEmpty()) share.put("subject", subject)
    return share
  }

  // ---------- notifications permission ----------

  fun askNotificationPermission() {
    if (Build.VERSION.SDK_INT < 33) return
    if (ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
    ActivityCompat.requestPermissions(this, arrayOf(Manifest.permission.POST_NOTIFICATIONS), NOTIFY_PERMISSION_REQUEST)
  }
}
