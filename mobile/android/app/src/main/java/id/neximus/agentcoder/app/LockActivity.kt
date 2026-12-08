package id.neximus.agentcoder.app

import android.os.Bundle
import androidx.fragment.app.FragmentActivity
import id.neximus.agentcoder.plugin.Biometric
import org.json.JSONObject

/**
 * The fingerprint / face / device PIN prompt (BiometricPrompt needs a FragmentActivity; NativeActivity is not one).
 * As the app lock it covers the app until answered, and a refusal sends the app to the background; asked by the
 * program (EXTRA_ANSWER, a Vault value) its answer goes back as the event "biometric" {ok, error}.
 */
class LockActivity : FragmentActivity() {
  companion object {
    const val EXTRA_REASON = "reason"
    const val EXTRA_ANSWER = "answer"
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val answer = intent.getBooleanExtra(EXTRA_ANSWER, false)
    Biometric.prompt(this, intent.getStringExtra(EXTRA_REASON) ?: "Unlock Neximus") { ok, error ->
      if (answer) {
        NeximusActivity.send("biometric", JSONObject().put("ok", ok).put("error", error ?: ""))
      } else if (!ok) {
        NeximusActivity.current?.moveTaskToBack(true)
      }
      finish()
    }
  }

  @Deprecated("Back is a refusal")
  override fun onBackPressed() {
    if (intent.getBooleanExtra(EXTRA_ANSWER, false)) {
      NeximusActivity.send("biometric", JSONObject().put("ok", false).put("error", "Cancelled"))
    } else {
      NeximusActivity.current?.moveTaskToBack(true)
    }
    finish()
  }
}
