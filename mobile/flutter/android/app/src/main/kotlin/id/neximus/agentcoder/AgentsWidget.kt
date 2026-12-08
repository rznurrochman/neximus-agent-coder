package id.neximus.agentcoder

import android.app.PendingIntent
import android.appwidget.AppWidgetManager
import android.appwidget.AppWidgetProvider
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.view.View
import android.widget.RemoteViews
import android.widget.RemoteViewsService

/** The home-screen widget: the paired server's agents with their state and the Vault requests waiting
 *  (AgentsStatus). A tap on an agent opens it in the app, on the header the app, on the Vault line the Vault; the
 *  button refreshes. Light / dark from values-night (the launcher inflates it with the phone's night mode).
 *
 *  The taps reach Dart as the notifications' do: MainActivity with the extra Notifier.EXTRA_OPEN ("agent:<id>",
 *  "view:vault", "vault-request:<id>") → event `notificationTap` (lib/main.dart). */
class AgentsWidget : AppWidgetProvider() {
  companion object {
    const val ACTION_REFRESH = "id.neximus.agentcoder.widget.REFRESH"
    // (request codes of the widget's PendingIntents, apart from the notifications' hashes)
    private const val RC_OPEN = 0x4e5801
    private const val RC_REFRESH = 0x4e5802
    private const val RC_VAULT = 0x4e5803
    private const val RC_ITEM = 0x4e5804
    private const val RC_EMPTY = 0x4e5805

    fun ids(ctx: Context): IntArray =
      AppWidgetManager.getInstance(ctx).getAppWidgetIds(ComponentName(ctx, AgentsWidget::class.java)) ?: IntArray(0)

    /** Redraws every placed widget from the cached state ([refreshing]: "Updating…" until the fetch ends). */
    fun updateAll(ctx: Context, refreshing: Boolean = false) {
      val ids = ids(ctx)
      if (ids.isEmpty()) return
      val m = AppWidgetManager.getInstance(ctx)
      val s = AgentsStatus.load(ctx)
      for (id in ids) m.updateAppWidget(id, views(ctx, id, s, refreshing))
      @Suppress("DEPRECATION")
      m.notifyAppWidgetViewDataChanged(ids, R.id.widget_list)
    }

    /** The app brought to the front (singleTask: onNewIntent when it runs), at [target] when one is given. */
    fun openApp(ctx: Context, target: String?, requestCode: Int): PendingIntent {
      val i = Intent(ctx, MainActivity::class.java)
        .setAction(Intent.ACTION_MAIN)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
      if (target != null) i.putExtra(Notifier.EXTRA_OPEN, target)
      return PendingIntent.getActivity(ctx, requestCode, i, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    private fun views(ctx: Context, widgetId: Int, s: AgentsStatus.Snapshot, refreshing: Boolean): RemoteViews {
      val v = RemoteViews(ctx.packageName, R.layout.widget_agents)
      v.setTextViewText(R.id.widget_summary, if (refreshing && s.paired) "Updating…" else AgentsStatus.widgetSummary(ctx, s))
      v.setOnClickPendingIntent(R.id.widget_header, openApp(ctx, null, RC_OPEN))
      val refresh = Intent(ctx, AgentsWidget::class.java).setAction(ACTION_REFRESH)
      v.setOnClickPendingIntent(R.id.widget_refresh, PendingIntent.getBroadcast(ctx, RC_REFRESH, refresh, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))

      if (s.paired && s.vault > 0) {
        v.setViewVisibility(R.id.widget_vault, View.VISIBLE)
        v.setTextViewText(R.id.widget_vault, if (s.vault == 1) "1 Vault request waiting" else "${s.vault} Vault requests waiting")
        // (one request: straight to it, as its notification does)
        val target = if (s.vault == 1 && s.vaultFirst.isNotEmpty()) "vault-request:${s.vaultFirst}" else "view:vault"
        v.setOnClickPendingIntent(R.id.widget_vault, openApp(ctx, target, RC_VAULT))
      } else {
        v.setViewVisibility(R.id.widget_vault, View.GONE)
      }

      // the list: rows from AgentsWidgetService (a data uri per widget, so Android does not share one adapter)
      val svc = Intent(ctx, AgentsWidgetService::class.java).putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, widgetId)
      svc.data = Uri.parse(svc.toUri(Intent.URI_INTENT_SCHEME))
      @Suppress("DEPRECATION")
      v.setRemoteAdapter(R.id.widget_list, svc)
      v.setEmptyView(R.id.widget_list, R.id.widget_empty)
      v.setTextViewText(R.id.widget_empty, AgentsStatus.emptyText(s))
      v.setOnClickPendingIntent(R.id.widget_empty, openApp(ctx, null, RC_EMPTY))
      // a row fills in its own target (mutable: Android 12+ wants it said, the intent is explicit)
      val template = Intent(ctx, MainActivity::class.java)
        .setAction(Intent.ACTION_MAIN)
        .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
      val mutable = if (Build.VERSION.SDK_INT >= 31) PendingIntent.FLAG_MUTABLE else 0
      v.setPendingIntentTemplate(R.id.widget_list, PendingIntent.getActivity(ctx, RC_ITEM, template, mutable or PendingIntent.FLAG_UPDATE_CURRENT))
      return v
    }
  }

  override fun onUpdate(ctx: Context, manager: AppWidgetManager, appWidgetIds: IntArray) {
    // (placed, or the 30 minute update: the cached state now, the server's in a moment)
    updateAll(ctx)
    val pending = goAsync()
    AgentsStatus.refresh(ctx) { pending.finish() }
  }

  override fun onAppWidgetOptionsChanged(ctx: Context, manager: AppWidgetManager, appWidgetId: Int, newOptions: Bundle) {
    updateAll(ctx)
  }

  override fun onReceive(ctx: Context, intent: Intent) {
    super.onReceive(ctx, intent)
    if (intent.action == ACTION_REFRESH) {
      updateAll(ctx, refreshing = true)
      val pending = goAsync()
      AgentsStatus.refresh(ctx) { pending.finish() }
    }
  }
}

/** The rows of the widget's list, from the cached state (AgentsStatus.load: no network here). */
class AgentsWidgetService : RemoteViewsService() {
  override fun onGetViewFactory(intent: Intent): RemoteViewsFactory = Factory(applicationContext)

  private class Factory(val ctx: Context) : RemoteViewsFactory {
    private var items = emptyList<AgentsStatus.Agent>()

    override fun onCreate() {}
    override fun onDataSetChanged() {
      items = AgentsStatus.load(ctx).agents
    }
    override fun onDestroy() {}
    override fun getCount(): Int = items.size

    override fun getViewAt(position: Int): RemoteViews {
      val v = RemoteViews(ctx.packageName, R.layout.widget_agent_item)
      val a = items.getOrNull(position) ?: return v
      v.setTextViewText(R.id.agent_name, a.name.ifEmpty { a.id })
      v.setTextViewText(R.id.agent_state, AgentsStatus.label(a.mood))
      v.setImageViewResource(R.id.agent_dot, AgentsStatus.dot(a.mood))
      v.setOnClickFillInIntent(R.id.agent_row, Intent().putExtra(Notifier.EXTRA_OPEN, "agent:${a.id}"))
      return v
    }

    override fun getLoadingView(): RemoteViews? = null
    override fun getViewTypeCount(): Int = 1
    override fun getItemId(position: Int): Long = items.getOrNull(position)?.id?.hashCode()?.toLong() ?: position.toLong()
    override fun hasStableIds(): Boolean = true
  }
}
