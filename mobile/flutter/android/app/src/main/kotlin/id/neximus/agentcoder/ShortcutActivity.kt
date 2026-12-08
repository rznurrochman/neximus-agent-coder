package id.neximus.agentcoder

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.os.Bundle
import androidx.core.content.pm.ShortcutInfoCompat
import androidx.core.content.pm.ShortcutManagerCompat
import androidx.core.graphics.drawable.IconCompat

/** The launcher shortcuts' target (long-press the app icon: res/xml/shortcuts.xml and the dynamic "last agent").
 *
 *  A trampoline: Android starts a static shortcut with NEW_TASK | CLEAR_TASK, which would destroy a running app (and
 *  its Flutter state). This activity runs in a task of its own, hands the target to MainActivity (singleTask: brought
 *  to the front, onNewIntent) and finishes, so the app keeps its state. The target travels as the notifications'
 *  does (Notifier.EXTRA_OPEN → event `notificationTap` in lib/main.dart). */
class ShortcutActivity : Activity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val target = intent?.getStringExtra(Notifier.EXTRA_OPEN)?.takeIf { Shortcuts.allowed(it) }
    val open = Intent(this, MainActivity::class.java)
      .setAction(Intent.ACTION_MAIN)
      .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
    if (target != null) open.putExtra(Notifier.EXTRA_OPEN, target)
    startActivity(open)
    finish()
  }
}

object Shortcuts {
  const val LAST_AGENT = "last-agent"

  /** The targets a shortcut may carry (the activity is exported: anything else just opens the app). */
  fun allowed(target: String): Boolean =
    (target.startsWith("agent:") && target.length > 6) || target == "view:konsole" || target == "view:vault" || target == "transfers"

  /** The dynamic shortcut of the last opened agent (Dart: `setLastAgent`). */
  fun setLastAgent(ctx: Context, id: String, name: String) {
    val intent = Intent(ctx, ShortcutActivity::class.java)
      .setAction(Intent.ACTION_VIEW)
      .putExtra(Notifier.EXTRA_OPEN, "agent:$id")
    val info = ShortcutInfoCompat.Builder(ctx, LAST_AGENT)
      .setShortLabel(name)
      .setLongLabel("Open $name")
      .setIcon(IconCompat.createWithResource(ctx, R.drawable.ic_shortcut_agent))
      .setIntent(intent)
      .setRank(0)
      .build()
    ShortcutManagerCompat.pushDynamicShortcut(ctx, info)
  }

  /** Unpaired, or another server: its agent's shortcut goes. */
  fun clear(ctx: Context) {
    try {
      ShortcutManagerCompat.removeDynamicShortcuts(ctx, listOf(LAST_AGENT))
    } catch (e: Exception) {
      // (a launcher without shortcuts)
    }
  }
}
