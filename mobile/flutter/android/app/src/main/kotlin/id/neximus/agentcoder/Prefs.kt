package id.neximus.agentcoder

import android.content.Context
import android.content.SharedPreferences

/** The paired server and the notify and lock settings, in the app's private SharedPreferences: the service, the boot
 *  receiver and the vault actions read them without Flutter running. The same file and keys as the 0.4.x app
 *  (android/plugin .../Prefs.kt), so an update keeps the user's choices. The Flutter side keeps its own copy of the
 *  server (encrypted storage) and feeds this one with `setServer`. */
object Prefs {
  private const val FILE = "neximus"

  /** The kinds of /ws/notify the user can turn off one by one. */
  val KINDS = listOf("agent.waiting", "agent.exited", "agent.limit", "vault.request", "guard", "monitor", "publish", "tasks")
  val LOCK_AFTER = listOf(0, 30, 60, 300)

  data class Server(val url: String, val token: String, val deviceId: String, val deviceName: String) {
    /** host[:port], for "Connected to ..." */
    val host: String get() = url.substringAfter("://").substringBefore('/')
  }

  fun of(ctx: Context): SharedPreferences = ctx.applicationContext.getSharedPreferences(FILE, Context.MODE_PRIVATE)

  fun server(ctx: Context): Server? {
    val p = of(ctx)
    val url = p.getString("server.url", null)?.takeIf { it.isNotEmpty() } ?: return null
    val token = p.getString("server.token", null)?.takeIf { it.isNotEmpty() } ?: return null
    return Server(url, token, p.getString("server.deviceId", "") ?: "", p.getString("server.deviceName", "") ?: "")
  }

  fun setServer(ctx: Context, s: Server?) {
    val e = of(ctx).edit()
    if (s == null) {
      e.remove("server.url").remove("server.token").remove("server.deviceId").remove("server.deviceName").remove("notify.lastId")
    } else {
      // (another server: its event ids mean nothing here)
      if (of(ctx).getString("server.url", null) != s.url) e.remove("notify.lastId")
      e.putString("server.url", s.url).putString("server.token", s.token).putString("server.deviceId", s.deviceId).putString("server.deviceName", s.deviceName)
    }
    e.apply()
  }

  fun notifyEnabled(ctx: Context): Boolean = of(ctx).getBoolean("notify.enabled", true)
  fun kindEnabled(ctx: Context, kind: String): Boolean = of(ctx).getBoolean("notify.kind.$kind", true)
  fun background(ctx: Context): Boolean = of(ctx).getBoolean("notify.background", true)

  /** `{enabled, background, kinds: {kind: on}}` for the channel. */
  fun notifySettings(ctx: Context): HashMap<String, Any> {
    val kinds = HashMap<String, Any>()
    for (k in KINDS) kinds[k] = kindEnabled(ctx, k)
    return hashMapOf("enabled" to notifyEnabled(ctx), "background" to background(ctx), "kinds" to kinds)
  }

  fun setNotifySettings(ctx: Context, s: Map<*, *>) {
    val e = of(ctx).edit()
    (s["enabled"] as? Boolean)?.let { e.putBoolean("notify.enabled", it) }
    (s["background"] as? Boolean)?.let { e.putBoolean("notify.background", it) }
    (s["kinds"] as? Map<*, *>)?.let { kinds -> for (k in KINDS) (kinds[k] as? Boolean)?.let { e.putBoolean("notify.kind.$k", it) } }
    e.apply()
  }

  fun appLock(ctx: Context): Boolean = of(ctx).getBoolean("lock.app", false)
  fun lockAfterSeconds(ctx: Context): Int = of(ctx).getInt("lock.after", 60)
  fun vaultBiometric(ctx: Context): Boolean = of(ctx).getBoolean("lock.vault", false)

  /** `{enabled, afterSeconds, vault}` for the channel. */
  fun lockSettings(ctx: Context): HashMap<String, Any> =
    hashMapOf("enabled" to appLock(ctx), "afterSeconds" to lockAfterSeconds(ctx), "vault" to vaultBiometric(ctx))

  fun setLockSettings(ctx: Context, s: Map<*, *>) {
    val e = of(ctx).edit()
    (s["enabled"] as? Boolean)?.let { e.putBoolean("lock.app", it) }
    (s["afterSeconds"] as? Number)?.let { n ->
      val v = n.toInt()
      // (the nearest of the offered times)
      e.putInt("lock.after", LOCK_AFTER.minByOrNull { Math.abs(it - v) } ?: 60)
    }
    (s["vault"] as? Boolean)?.let { e.putBoolean("lock.vault", it) }
    e.apply()
  }

  fun lastEventId(ctx: Context): Long = of(ctx).getLong("notify.lastId", 0L)
  fun setLastEventId(ctx: Context, id: Long) = of(ctx).edit().putLong("notify.lastId", id).apply()
}
