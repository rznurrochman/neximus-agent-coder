package id.neximus.agentcoder

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent

/** After a reboot (or an update of the app) the notification service comes back, when it should run in the
 *  background ("Keep connected in the background"). */
class BootReceiver : BroadcastReceiver() {
  override fun onReceive(context: Context, intent: Intent) {
    if (intent.action == Intent.ACTION_BOOT_COMPLETED || intent.action == Intent.ACTION_MY_PACKAGE_REPLACED) {
      NotifyService.sync(context)
    }
  }
}
