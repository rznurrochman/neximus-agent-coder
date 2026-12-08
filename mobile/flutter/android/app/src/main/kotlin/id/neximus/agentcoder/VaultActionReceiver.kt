package id.neximus.agentcoder

// Copied from the 0.4.x app (android/plugin/android/src/main/java/id/neximus/agentcoder/plugin/), package moved.

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import android.widget.Toast
import androidx.core.app.NotificationManagerCompat
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject
import java.util.concurrent.TimeUnit

/** Allow once / Always / Deny on a vault request's notification: answers the server directly
 *  (`POST /api/vault/requests/{id}` with `{decision}`, src/server/api_vault.rs `decide`). */
class VaultActionReceiver : BroadcastReceiver() {
  companion object {
    const val EXTRA_REQUEST = "requestId"
    const val EXTRA_DECISION = "decision"
    const val EXTRA_NOTIFICATION = "notificationId"
    private val client = OkHttpClient.Builder().connectTimeout(10, TimeUnit.SECONDS).readTimeout(20, TimeUnit.SECONDS).build()
  }

  override fun onReceive(context: Context, intent: Intent) {
    val requestId = intent.getStringExtra(EXTRA_REQUEST) ?: return
    val decision = intent.getStringExtra(EXTRA_DECISION) ?: return
    val notificationId = intent.getIntExtra(EXTRA_NOTIFICATION, 0)
    val server = Prefs.server(context) ?: return
    val ctx = context.applicationContext
    val pending = goAsync()
    Thread {
      val message = try {
        val body = JSONObject().put("decision", decision).toString().toRequestBody("application/json".toMediaType())
        val req = Request.Builder()
          .url("${server.url}/api/vault/requests/${android.net.Uri.encode(requestId)}")
          .header("Authorization", "Bearer ${server.token}")
          .post(body)
          .build()
        client.newCall(req).execute().use { resp ->
          when {
            resp.isSuccessful -> null
            // (decided elsewhere, or timed out)
            resp.code == 410 -> "This request was already answered or has expired."
            else -> JSONObject(resp.body?.string() ?: "{}").optString("error").ifEmpty { "The server answered ${resp.code}." }
          }
        }
      } catch (e: Exception) {
        "The server cannot be reached."
      }
      if (message == null || message.startsWith("This request")) NotificationManagerCompat.from(ctx).cancel(notificationId)
      if (message != null) Handler(Looper.getMainLooper()).post { Toast.makeText(ctx, "Vault: $message", Toast.LENGTH_LONG).show() }
      pending.finish()
    }.start()
  }
}
