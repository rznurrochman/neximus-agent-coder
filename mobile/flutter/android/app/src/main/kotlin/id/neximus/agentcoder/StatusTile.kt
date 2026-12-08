package id.neximus.agentcoder

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.graphics.drawable.Icon
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import android.util.Log

/** The Quick Settings tile "Neximus": the agents running and the Vault requests waiting as its subtitle
 *  (Android 10+), from the same state as the widget (AgentsStatus); a tap opens the app. Not an "active" tile: it
 *  draws when the panel opens, and fetches then when the cached state is older than [STALE_MS]. */
class StatusTile : TileService() {
  companion object {
    private const val TAG = "NeximusTile"
    private const val STALE_MS = 30_000L
    private val main = Handler(Looper.getMainLooper())
    /** the tile while the panel shows it */
    @Volatile private var listening: StatusTile? = null

    /** The state changed: redraws a showing tile (and asks Android to, where it still honours that for a tile that
     *  is not active). */
    fun update(ctx: Context) {
      main.post { listening?.render() }
      if (!AgentsStatus.tileAdded(ctx)) return
      try {
        TileService.requestListeningState(ctx, ComponentName(ctx, StatusTile::class.java))
      } catch (e: Exception) {
        Log.w(TAG, "requestListeningState: $e")
      }
    }
  }

  override fun onTileAdded() {
    super.onTileAdded()
    AgentsStatus.setTileAdded(this, true)
    AgentsStatus.refresh(this)
  }

  override fun onTileRemoved() {
    AgentsStatus.setTileAdded(this, false)
    super.onTileRemoved()
  }

  override fun onStartListening() {
    super.onStartListening()
    listening = this
    // (a tile placed before this flag existed counts too)
    AgentsStatus.setTileAdded(this, true)
    render()
    if (AgentsStatus.stale(this, STALE_MS)) AgentsStatus.refresh(this)
  }

  override fun onStopListening() {
    if (listening === this) listening = null
    super.onStopListening()
  }

  override fun onClick() {
    super.onClick()
    // (on the lock screen: unlock first, as the app may hold secrets)
    if (isLocked) unlockAndRun { open() } else open()
  }

  private fun open() {
    val intent = Intent(this, MainActivity::class.java)
      .setAction(Intent.ACTION_MAIN)
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    if (Build.VERSION.SDK_INT >= 34) {
      // (Android 14+ refuses the Intent overload)
      startActivityAndCollapse(PendingIntent.getActivity(this, 0x4e5810, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT))
    } else {
      @Suppress("DEPRECATION")
      startActivityAndCollapse(intent)
    }
  }

  private fun render() {
    val t = qsTile ?: return
    val s = AgentsStatus.load(this)
    val sub = AgentsStatus.tileSubtitle(s)
    t.label = getString(R.string.tile_label)
    t.icon = Icon.createWithResource(this, R.drawable.ic_stat_neximus)
    // active (lit) while an agent runs; never "unavailable": a tap must still open the app to pair
    t.state = if (s.paired && s.running > 0) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
    if (Build.VERSION.SDK_INT >= 29) t.subtitle = sub
    t.contentDescription = "Neximus: $sub"
    t.updateTile()
  }
}
