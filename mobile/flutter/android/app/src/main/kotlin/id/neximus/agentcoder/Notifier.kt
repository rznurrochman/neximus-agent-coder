package id.neximus.agentcoder

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import org.json.JSONObject

/** The Android notifications of the server's events (/ws/notify): one channel per kind, so each can also be tuned in
 *  Android's own settings; a tap opens the app (MainActivity tells Dart: `notificationTap`), vault requests carry
 *  Allow / Always / Deny actions answered without opening the app (VaultActionReceiver). */
object Notifier {
  const val SERVICE_CHANNEL = "service"
  const val SERVICE_ID = 1
  /** the extras of the activity intent a tapped notification opens: where it leads, the event's kind and data */
  const val EXTRA_OPEN = "id.neximus.agentcoder.OPEN"
  const val EXTRA_KIND = "id.neximus.agentcoder.KIND"
  const val EXTRA_DATA = "id.neximus.agentcoder.DATA"
  /** events older than this (a phone that was offline for long) are not shown any more */
  private const val MAX_AGE_MS = 6L * 3600 * 1000

  private val NAMES = mapOf(
    "agent.waiting" to "An agent waits for you",
    "agent.exited" to "An agent stopped on its own",
    "agent.limit" to "An account hit its usage limit",
    "vault.request" to "An agent asks the Vault",
    "guard" to "Guard events",
    "monitor" to "Monitor alerts",
    "publish" to "Publish flow notifications",
    "tasks" to "Background tasks finished / failed",
  )

  const val TRANSFER_CHANNEL = "transfers"

  fun ensureChannels(ctx: Context) {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
    val nm = ctx.getSystemService(NotificationManager::class.java) ?: return
    val list = mutableListOf(
      NotificationChannel(SERVICE_CHANNEL, "Connection to the server", NotificationManager.IMPORTANCE_MIN).apply {
        description = "The ongoing notification while the app listens for the server's events"
        setShowBadge(false)
      },
    )
    list.add(NotificationChannel(TRANSFER_CHANNEL, "Downloads", NotificationManager.IMPORTANCE_LOW).apply {
      description = "Files downloading from the server, and when they are saved"
      setShowBadge(false)
    })
    for (k in Prefs.KINDS) {
      val importance = if (k == "vault.request" || k == "agent.waiting") NotificationManager.IMPORTANCE_HIGH else NotificationManager.IMPORTANCE_DEFAULT
      list.add(NotificationChannel(k, NAMES[k] ?: k, importance))
    }
    nm.createNotificationChannels(list)
  }

  /** The id of an event's notification: one per agent and kind, one per vault request, else one per event. */
  private fun notificationId(kind: String, data: JSONObject, eventId: Long): Int = when {
    kind == "vault.request" || kind == "vault.decided" -> "vault:${data.optString("requestId")}".hashCode()
    kind.startsWith("agent.") && data.optString("agentId").isNotEmpty() -> "$kind:${data.optString("agentId")}".hashCode()
    else -> (eventId and 0x7fffffff).toInt()
  }

  /** Where a tap leads: "agent:<id>", "vault-request:<id>", "view:<menu>" (the 0.4.x targets; Dart maps them). */
  private fun target(kind: String, data: JSONObject): String = when (kind) {
    "agent.waiting", "agent.exited", "agent.limit" ->
      data.optString("agentId").takeIf { it.isNotEmpty() }?.let { "agent:$it" } ?: "view:accounts"
    "vault.request" -> "vault-request:${data.optString("requestId")}"
    "guard", "monitor", "publish", "tasks" -> "view:$kind"
    else -> "view:agents"
  }

  /** The intent of a tap: MainActivity, brought to the front (singleTask: onNewIntent when it runs). */
  fun openIntent(ctx: Context, target: String, requestCode: Int, kind: String = "", data: JSONObject? = null): PendingIntent {
    val launch = Intent(ctx, MainActivity::class.java)
      .setAction(Intent.ACTION_MAIN)
      .putExtra(EXTRA_OPEN, target)
      .putExtra(EXTRA_KIND, kind)
      .putExtra(EXTRA_DATA, (data ?: JSONObject()).toString())
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    return PendingIntent.getActivity(ctx, requestCode, launch, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
  }

  /** Shows (or, for vault.decided, dismisses) the notification of one event of /ws/notify. */
  fun show(ctx: Context, ev: JSONObject) {
    val kind = ev.optString("kind")
    val data = ev.optJSONObject("data") ?: JSONObject()
    val id = notificationId(kind, data, ev.optLong("id"))
    val nm = NotificationManagerCompat.from(ctx)
    if (kind == "vault.decided") {
      nm.cancel(id)
      return
    }
    if (kind !in Prefs.KINDS || !Prefs.notifyEnabled(ctx) || !Prefs.kindEnabled(ctx, kind)) return
    val at = ev.optLong("at", 0L)
    if (at > 0 && System.currentTimeMillis() - at > MAX_AGE_MS) return
    if (!nm.areNotificationsEnabled()) return
    ensureChannels(ctx)
    val b = NotificationCompat.Builder(ctx, kind)
      .setSmallIcon(R.drawable.ic_stat_neximus)
      .setContentTitle(ev.optString("title", "Neximus"))
      .setContentText(ev.optString("body"))
      .setStyle(NotificationCompat.BigTextStyle().bigText(ev.optString("body")))
      .setAutoCancel(true)
      .setContentIntent(openIntent(ctx, target(kind, data), id, kind, data))
      .setCategory(if (kind == "vault.request") NotificationCompat.CATEGORY_STATUS else NotificationCompat.CATEGORY_MESSAGE)
    if (at > 0) b.setWhen(at).setShowWhen(true)
    if (kind == "vault.request") {
      val requestId = data.optString("requestId")
      // (a secret is not handed out from a locked phone: Android asks to unlock before the action runs)
      b.setVisibility(NotificationCompat.VISIBILITY_PRIVATE).setPriority(NotificationCompat.PRIORITY_HIGH)
      for ((decision, label) in listOf("once" to "Allow once", "always" to "Always", "deny" to "Deny")) {
        val intent = Intent(ctx, VaultActionReceiver::class.java)
          .putExtra(VaultActionReceiver.EXTRA_REQUEST, requestId)
          .putExtra(VaultActionReceiver.EXTRA_DECISION, decision)
          .putExtra(VaultActionReceiver.EXTRA_NOTIFICATION, id)
        val pi = PendingIntent.getBroadcast(ctx, "$requestId:$decision".hashCode(), intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        b.addAction(NotificationCompat.Action.Builder(0, label, pi).setAuthenticationRequired(true).build())
      }
    }
    try {
      nm.notify(id, b.build())
    } catch (e: SecurityException) {
      // POST_NOTIFICATIONS was refused
    }
  }

  /** The notification id of a download of the app (apart from the events' ids). */
  fun transferId(id: Int): Int = "transfer:$id".hashCode()

  /** A download of the app (lib/core/transfers.dart): state "running" (progress 0..100, -1: unknown), "done" (a
   *  tap opens the saved file when there is a uri, else the app's Downloads list) or "failed". */
  fun transfer(ctx: Context, id: Int, title: String, text: String, progress: Int, state: String, uri: String, mime: String) {
    val nm = NotificationManagerCompat.from(ctx)
    if (!nm.areNotificationsEnabled()) return
    ensureChannels(ctx)
    val nid = transferId(id)
    val running = state == "running"
    val tap = if (state == "done" && uri.isNotEmpty()) {
      val view = Intent(Intent.ACTION_VIEW).setDataAndType(android.net.Uri.parse(uri), mime.ifEmpty { "*/*" }).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_ACTIVITY_NEW_TASK)
      PendingIntent.getActivity(ctx, nid, Intent.createChooser(view, null).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK), PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    } else {
      openIntent(ctx, "transfers", nid)
    }
    val b = NotificationCompat.Builder(ctx, TRANSFER_CHANNEL)
      .setSmallIcon(if (running) android.R.drawable.stat_sys_download else R.drawable.ic_stat_neximus)
      .setContentTitle(title)
      .setContentText(text)
      .setOnlyAlertOnce(true)
      .setOngoing(running)
      .setAutoCancel(!running)
      .setContentIntent(tap)
      .setCategory(NotificationCompat.CATEGORY_PROGRESS)
      .setPriority(NotificationCompat.PRIORITY_LOW)
    if (running) b.setProgress(100, progress.coerceIn(0, 100), progress < 0)
    try {
      nm.notify(nid, b.build())
    } catch (e: SecurityException) {
      // POST_NOTIFICATIONS was refused
    }
  }
}
