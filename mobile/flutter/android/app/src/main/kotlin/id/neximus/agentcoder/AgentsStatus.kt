package id.neximus.agentcoder

import android.content.Context
import android.os.Handler
import android.os.HandlerThread
import android.os.SystemClock
import android.util.Log
import okhttp3.OkHttpClient
import okhttp3.Request
import org.json.JSONArray
import org.json.JSONObject
import java.io.IOException
import java.util.Date
import java.util.concurrent.TimeUnit

/** What the home-screen widget (AgentsWidget) and the Quick Settings tile (StatusTile) show: the paired server's
 *  agents (GET /api/agents, src/server/api.rs agent_view: id, name, status {state, activity, exitCode}) and the Vault
 *  requests waiting for the user (GET /api/vault/requests: [{id, agentId, agent, item, field, at}]), fetched with the
 *  device token of Prefs.
 *
 *  The last answer is kept in SharedPreferences, so both draw at once and also without a network. Fetches run on one
 *  worker thread (never the main one); the events of /ws/notify refresh at most every [DEBOUNCE_MS], and only while
 *  a widget or the tile is placed (no traffic for users who use neither). */
object AgentsStatus {
  private const val TAG = "NeximusStatus"
  private const val FILE = "neximus.status"
  private const val DEBOUNCE_MS = 5_000L
  private const val KEY_TILE = "tile.added"

  /** mood: waiting | working | idle | stopping | crashed | off (as lib/features/workspace/ws_data.dart Agent.mood) */
  data class Agent(val id: String, val name: String, val mood: String)

  data class Snapshot(
    val paired: Boolean,
    val agents: List<Agent>,
    val vault: Int,
    /** the id of the first waiting Vault request (a tap on "1 Vault request" opens it) */
    val vaultFirst: String,
    /** when the server last answered (0: never) */
    val at: Long,
    /** why the last fetch failed ("" when it did not) */
    val error: String,
  ) {
    val running: Int get() = agents.count { it.mood == "working" || it.mood == "idle" || it.mood == "waiting" }
    val waiting: Int get() = agents.count { it.mood == "waiting" }
  }

  private val client by lazy {
    OkHttpClient.Builder()
      .connectTimeout(8, TimeUnit.SECONDS)
      .readTimeout(10, TimeUnit.SECONDS)
      // (a widget update runs in a broadcast's goAsync time: two calls must end well before it)
      .callTimeout(15, TimeUnit.SECONDS)
      .build()
  }
  private val worker: Handler by lazy { Handler(HandlerThread("neximus-status").apply { start() }.looper) }
  /** the worker's own state (only read and written on it) */
  private var lastFetch = 0L
  private var queued = false

  private fun prefs(ctx: Context) = ctx.applicationContext.getSharedPreferences(FILE, Context.MODE_PRIVATE)

  // ---------- reading ----------

  /** The last known state (no network). */
  fun load(ctx: Context): Snapshot {
    val server = Prefs.server(ctx) ?: return Snapshot(false, emptyList(), 0, "", 0, "")
    val empty = Snapshot(true, emptyList(), 0, "", 0, "")
    val raw = prefs(ctx).getString("snapshot", null) ?: return empty
    return try {
      val o = JSONObject(raw)
      // (the cache of another server means nothing here)
      if (o.optString("server") != server.url) return empty
      val list = o.optJSONArray("agents") ?: JSONArray()
      val agents = (0 until list.length()).mapNotNull { i ->
        list.optJSONObject(i)?.let { Agent(it.optString("id"), it.optString("name"), it.optString("mood", "off")) }
      }
      Snapshot(true, agents, o.optInt("vault"), o.optString("vaultFirst"), o.optLong("at"), o.optString("error"))
    } catch (e: Exception) {
      empty
    }
  }

  /** The last fetch is older than [ms] (or never was). */
  fun stale(ctx: Context, ms: Long): Boolean = System.currentTimeMillis() - load(ctx).at > ms

  fun tileAdded(ctx: Context): Boolean = prefs(ctx).getBoolean(KEY_TILE, false)
  fun setTileAdded(ctx: Context, on: Boolean) {
    if (tileAdded(ctx) != on) prefs(ctx).edit().putBoolean(KEY_TILE, on).apply()
  }

  /** A widget or the tile shows the state: only then is it worth fetching. */
  private fun shown(ctx: Context): Boolean = AgentsWidget.ids(ctx).isNotEmpty() || tileAdded(ctx)

  // ---------- refreshing ----------

  /** Fetches now (the widget's refresh button and its periodic update, the tile when it shows); [done] runs on the
   *  worker thread once the widget and tile were redrawn. */
  fun refresh(ctx: Context, done: (() -> Unit)? = null) {
    val app = ctx.applicationContext
    worker.post {
      try {
        // (a double tap on refresh: one fetch)
        if (SystemClock.elapsedRealtime() - lastFetch > 1_500L || lastFetch == 0L) fetch(app)
        publish(app)
      } finally {
        done?.invoke()
      }
    }
  }

  /** Something changed (an event of /ws/notify, the app left, another server): a refresh, at most every
   *  [DEBOUNCE_MS], and none when nothing shows it. */
  fun changed(ctx: Context) {
    val app = ctx.applicationContext
    if (!shown(app)) return
    worker.post {
      if (queued) return@post
      queued = true
      val wait = (lastFetch + DEBOUNCE_MS - SystemClock.elapsedRealtime()).coerceAtLeast(500L)
      worker.postDelayed({
        queued = false
        fetch(app)
        publish(app)
      }, wait)
    }
  }

  /** The paired server changed (or was forgotten): the old list goes at once, the new one is fetched. */
  fun serverChanged(ctx: Context) {
    val app = ctx.applicationContext
    prefs(app).edit().remove("snapshot").apply()
    worker.post { publish(app) }
    changed(app)
  }

  private fun publish(ctx: Context) {
    try {
      AgentsWidget.updateAll(ctx)
    } catch (e: Exception) {
      Log.w(TAG, "widget: $e")
    }
    StatusTile.update(ctx)
  }

  private class HttpError(val code: Int) : IOException("HTTP $code")

  /** GET [path] of the server, its body (the worker thread). */
  private fun get(server: Prefs.Server, path: String): String {
    val req = Request.Builder().url(server.url + path)
      .header("Authorization", "Bearer ${server.token}")
      .header("Accept", "application/json")
      .build()
    client.newCall(req).execute().use { r ->
      if (!r.isSuccessful) throw HttpError(r.code)
      return r.body?.string() ?: ""
    }
  }

  private fun fetch(ctx: Context) {
    lastFetch = SystemClock.elapsedRealtime()
    val server = Prefs.server(ctx) ?: return
    val old = load(ctx)
    val out = JSONObject().put("server", server.url)
    try {
      val list = JSONArray(get(server, "/api/agents"))
      val agents = JSONArray()
      val parsed = (0 until list.length()).mapNotNull { list.optJSONObject(it) }.map { a ->
        Agent(a.optString("id"), a.optString("name"), moodOf(a.optJSONObject("status") ?: JSONObject()))
      }
      // the ones that need the user first, then the busy ones, the stopped ones last (the order of the server kept
      // within each)
      for (a in parsed.sortedBy { ORDER.indexOf(it.mood).let { i -> if (i < 0) ORDER.size else i } }) {
        agents.put(JSONObject().put("id", a.id).put("name", a.name).put("mood", a.mood))
      }
      out.put("agents", agents).put("at", System.currentTimeMillis()).put("error", "")
      // (the Vault count alone failing keeps the last count; the agents still show)
      try {
        val reqs = JSONArray(get(server, "/api/vault/requests"))
        out.put("vault", reqs.length()).put("vaultFirst", reqs.optJSONObject(0)?.optString("id") ?: "")
      } catch (e: Exception) {
        Log.w(TAG, "vault requests: $e")
        out.put("vault", old.vault).put("vaultFirst", old.vaultFirst)
      }
    } catch (e: Exception) {
      Log.w(TAG, "agents: $e")
      val error = when ((e as? HttpError)?.code) {
        null -> "Can't reach the server"
        401 -> "Sign-in expired: open Neximus"
        403 -> "The server refused this phone"
        else -> "Server error (${(e as HttpError).code})"
      }
      // (the last list stays, marked as offline)
      val agents = JSONArray()
      for (a in old.agents) agents.put(JSONObject().put("id", a.id).put("name", a.name).put("mood", a.mood))
      out.put("agents", agents).put("at", old.at).put("error", error).put("vault", old.vault).put("vaultFirst", old.vaultFirst)
    }
    // (the phone was unpaired while it fetched: nothing is kept)
    if (Prefs.server(ctx)?.url != server.url) return
    prefs(ctx).edit().putString("snapshot", out.toString()).apply()
  }

  private val ORDER = listOf("waiting", "working", "idle", "stopping", "crashed", "off")

  /** status {state, activity, exitCode} → a mood (ws_data.dart Agent.mood). */
  private fun moodOf(s: JSONObject): String = when (s.optString("state")) {
    "running" -> when (s.optString("activity")) { "waiting" -> "waiting"; "idle" -> "idle"; else -> "working" }
    "stopping" -> "stopping"
    "exited" -> if (!s.isNull("exitCode") && s.has("exitCode") && s.optInt("exitCode") != 0) "crashed" else "off"
    else -> "off"
  }

  // ---------- words ----------

  fun label(mood: String): String = when (mood) {
    "waiting" -> "waiting for you"
    "working" -> "working"
    "idle" -> "idle"
    "stopping" -> "stopping…"
    "crashed" -> "crashed"
    else -> "stopped"
  }

  fun dot(mood: String): Int = when (mood) {
    "waiting" -> R.drawable.widget_dot_waiting
    "working" -> R.drawable.widget_dot_working
    "idle" -> R.drawable.widget_dot_idle
    "crashed" -> R.drawable.widget_dot_crashed
    else -> R.drawable.widget_dot_off
  }

  private fun agentsRunning(n: Int) = when (n) { 0 -> "No agents running"; 1 -> "1 agent running"; else -> "$n agents running" }

  /** The widget's line under its title. */
  fun widgetSummary(ctx: Context, s: Snapshot): String = when {
    !s.paired -> "Not paired"
    s.error.isNotEmpty() && s.at == 0L -> s.error
    s.error.isNotEmpty() -> "Offline · updated ${android.text.format.DateFormat.getTimeFormat(ctx).format(Date(s.at))}"
    s.at == 0L -> "Loading…"
    else -> listOfNotNull(agentsRunning(s.running), if (s.waiting > 0) "${s.waiting} waiting" else null).joinToString(" · ")
  }

  /** The tile's subtitle (Android 10+): "2 agents running · 1 waiting · 1 Vault". */
  fun tileSubtitle(s: Snapshot): String = when {
    !s.paired -> "Not paired"
    s.error.isNotEmpty() && s.at == 0L -> s.error
    s.at == 0L -> "Loading…"
    else -> listOfNotNull(
      agentsRunning(s.running),
      if (s.waiting > 0) "${s.waiting} waiting" else null,
      if (s.vault > 0) "${s.vault} Vault" else null,
    ).joinToString(" · ")
  }

  fun emptyText(s: Snapshot): String = when {
    !s.paired -> "Open Neximus to pair"
    s.error.isNotEmpty() -> s.error
    s.at == 0L -> "Loading…"
    else -> "No agents yet"
  }
}
