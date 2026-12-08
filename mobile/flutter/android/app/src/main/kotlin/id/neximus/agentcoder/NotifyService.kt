package id.neximus.agentcoder

// Copied from the 0.4.x app (android/plugin/android/src/main/java/id/neximus/agentcoder/plugin/), package moved.

import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/** Holds the WebSocket to the server's /ws/notify and turns its events into notifications.
 *
 *  With "keep connected in the background" on it is a foreground service ("Connected to <server>") that also
 *  starts after a reboot; with it off it runs only while the app is in front. `since` (the last event id seen) is
 *  kept across reconnects and restarts, so nothing is missed and nothing is shown twice. */
class NotifyService : Service() {
  companion object {
    private const val TAG = "NeximusNotify"
    private const val EXTRA_FOREGROUND = "foreground"
    private const val MAX_BACKOFF_MS = 60_000L

    /** Called when the server says this device was revoked (MainActivity tells Dart: `unpaired`). */
    @Volatile var onRevoked: (() -> Unit)? = null

    fun revoked(ctx: Context) {
      Prefs.setServer(ctx, null)
      ctx.applicationContext.stopService(Intent(ctx.applicationContext, NotifyService::class.java))
      // (the widget and tile say "Open Neximus to pair"; the last agent's shortcut goes)
      Shortcuts.clear(ctx)
      AgentsStatus.serverChanged(ctx)
      onRevoked?.invoke()
    }

    /** Whether the app's activity is in front (MainActivity keeps it). */
    @Volatile var appInFront = false

    /** Starts, restarts or stops the service as the settings and the app's state say. */
    fun sync(ctx: Context) {
      val app = ctx.applicationContext
      val server = Prefs.server(app)
      val want = server != null && Prefs.notifyEnabled(app) && (Prefs.background(app) || appInFront)
      if (!want) {
        app.stopService(Intent(app, NotifyService::class.java))
        return
      }
      val foreground = Prefs.background(app)
      val intent = Intent(app, NotifyService::class.java).putExtra(EXTRA_FOREGROUND, foreground)
      try {
        if (foreground) ContextCompat.startForegroundService(app, intent) else app.startService(intent)
      } catch (e: Exception) {
        // (Android refuses a start from the background: the next resume or boot starts it)
        Log.w(TAG, "start: $e")
      }
    }
  }

  private val main = Handler(Looper.getMainLooper())
  private val client = OkHttpClient.Builder()
    .connectTimeout(15, TimeUnit.SECONDS)
    .readTimeout(0, TimeUnit.MILLISECONDS)
    .pingInterval(30, TimeUnit.SECONDS)
    .build()
  private var socket: WebSocket? = null
  /** bumped by every connect: the callbacks of an older socket are ignored */
  private var generation = 0
  private var connected = false
  private var backoff = 1_000L
  private var serverUrl: String? = null
  private var foreground = false
  private var networkCallback: ConnectivityManager.NetworkCallback? = null
  private val reconnect = Runnable { connect() }

  override fun onBind(intent: Intent?): IBinder? = null

  override fun onCreate() {
    super.onCreate()
    Notifier.ensureChannels(this)
    val cm = getSystemService(ConnectivityManager::class.java)
    val cb = object : ConnectivityManager.NetworkCallback() {
      // (back online: try at once instead of waiting out the backoff)
      override fun onAvailable(network: Network) {
        main.post {
          if (!connected) {
            backoff = 1_000L
            main.removeCallbacks(reconnect)
            connect()
          }
        }
      }
    }
    try {
      cm?.registerDefaultNetworkCallback(cb)
      networkCallback = cb
    } catch (e: Exception) {
      Log.w(TAG, "network callback: $e")
    }
  }

  override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
    val server = Prefs.server(this)
    if (server == null || !Prefs.notifyEnabled(this)) {
      stopSelf()
      return START_NOT_STICKY
    }
    foreground = intent?.getBooleanExtra(EXTRA_FOREGROUND, Prefs.background(this)) ?: Prefs.background(this)
    if (foreground) {
      val type = if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0
      try {
        ServiceCompat.startForeground(this, Notifier.SERVICE_ID, ongoing(server, connected), type)
      } catch (e: Exception) {
        Log.w(TAG, "foreground: $e")
      }
    } else {
      ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
    }
    // (another server, or a new token: a new connection)
    if (serverUrl != server.url + server.token) {
      serverUrl = server.url + server.token
      socket?.cancel()
      socket = null
      connected = false
      backoff = 1_000L
      main.removeCallbacks(reconnect)
      connect()
    } else if (socket == null) {
      connect()
    }
    return if (foreground) START_STICKY else START_NOT_STICKY
  }

  private fun ongoing(server: Prefs.Server, up: Boolean) =
    NotificationCompat.Builder(this, Notifier.SERVICE_CHANNEL)
      .setSmallIcon(R.drawable.ic_stat_neximus)
      .setContentTitle(if (up) "Connected to ${server.host}" else "Connecting to ${server.host}…")
      .setContentText("Notifications of your agents arrive here.")
      .setOngoing(true)
      .setSilent(true)
      .setPriority(NotificationCompat.PRIORITY_MIN)
      .setContentIntent(Notifier.openIntent(this, "view:agents", Notifier.SERVICE_ID))
      .build()

  private fun updateOngoing() {
    if (!foreground) return
    val server = Prefs.server(this) ?: return
    try {
      androidx.core.app.NotificationManagerCompat.from(this).notify(Notifier.SERVICE_ID, ongoing(server, connected))
    } catch (e: SecurityException) {
      // no notification permission: the service runs anyway
    }
  }

  private fun connect() {
    val server = Prefs.server(this) ?: run { stopSelf(); return }
    socket?.cancel()
    val since = Prefs.lastEventId(this)
    val base = server.url.replaceFirst("https://", "wss://").replaceFirst("http://", "ws://")
    val url = "$base/ws/notify" + if (since > 0) "?since=$since" else ""
    val req = Request.Builder().url(url).header("Authorization", "Bearer ${server.token}").build()
    generation++
    socket = client.newWebSocket(req, Listener(generation))
  }

  private fun scheduleReconnect(delay: Long) {
    main.removeCallbacks(reconnect)
    main.postDelayed(reconnect, delay)
  }

  private inner class Listener(val gen: Int) : WebSocketListener() {
    private fun current() = gen == generation && serverUrl != null

    override fun onOpen(webSocket: WebSocket, response: Response) {
      main.post {
        if (!current()) return@post
        connected = true
        backoff = 1_000L
        updateOngoing()
        // (back online: what changed meanwhile reaches the widget and tile)
        AgentsStatus.changed(this@NotifyService)
      }
    }

    override fun onMessage(webSocket: WebSocket, text: String) {
      val ev = try { JSONObject(text) } catch (e: Exception) { return }
      val kind = ev.optString("kind")
      if (kind == "ping" || kind == "pong" || kind.isEmpty()) return
      val id = ev.optLong("id", 0L)
      val ctx = this@NotifyService
      if (id > 0) {
        if (id <= Prefs.lastEventId(ctx)) return
        Prefs.setLastEventId(ctx, id)
      }
      Notifier.show(ctx, ev)
      // an agent's state or a Vault request changed: the widget and tile refresh (debounced, off this thread)
      if (kind.startsWith("agent.") || kind.startsWith("vault.")) AgentsStatus.changed(ctx)
    }

    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
      webSocket.close(1000, null)
      lost(if (code == 4401) 401 else null)
    }

    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) = lost(if (code == 4401) 401 else null)

    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) = lost(response?.code)

    private fun lost(status: Int?) {
      main.post {
        if (!current()) return@post
        connected = false
        socket = null
        // revoked on the server (close 4401 "Revoked", or 401 at the upgrade): the app forgets the server and
        // shows the connect page; nothing is retried
        if (status == 401) {
          revoked(this@NotifyService)
          return@post
        }
        updateOngoing()
        val delay = if (status == 403) 5 * 60_000L else backoff
        backoff = (backoff * 2).coerceAtMost(MAX_BACKOFF_MS)
        scheduleReconnect(delay)
      }
    }
  }

  override fun onDestroy() {
    main.removeCallbacks(reconnect)
    serverUrl = null
    socket?.close(1000, null)
    socket = null
    networkCallback?.let { cb -> try { getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(cb) } catch (e: Exception) {} }
    super.onDestroy()
  }
}
