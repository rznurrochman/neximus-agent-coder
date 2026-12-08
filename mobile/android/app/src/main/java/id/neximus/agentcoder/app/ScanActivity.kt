package id.neximus.agentcoder.app

import android.Manifest
import android.content.pm.PackageManager
import android.graphics.Color
import android.os.Bundle
import android.util.Size
import android.view.Gravity
import android.view.ViewGroup
import android.widget.Button
import android.widget.FrameLayout
import android.widget.TextView
import androidx.activity.result.contract.ActivityResultContracts
import androidx.appcompat.app.AppCompatActivity
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.Preview
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.view.PreviewView
import androidx.core.content.ContextCompat
import com.google.mlkit.vision.barcode.BarcodeScannerOptions
import com.google.mlkit.vision.barcode.BarcodeScanning
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.common.InputImage
import org.json.JSONObject
import java.util.concurrent.Executors

/**
 * The QR scanner of the pairing (CameraX + ML Kit's bundled barcode model: no Play services needed). The first QR
 * code read goes to the program as the event "qr" {text}; Back or Cancel sends "qr" {cancelled: true}.
 */
class ScanActivity : AppCompatActivity() {
  private val analysis = Executors.newSingleThreadExecutor()
  private var done = false
  private lateinit var preview: PreviewView

  private val permission = registerForActivityResult(ActivityResultContracts.RequestPermission()) { granted ->
    if (granted) start() else finishWith(JSONObject().put("error", "The app may not use the camera: allow it in Android Settings > Apps > Neximus, or connect with the address and password."))
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)
    val dp = resources.displayMetrics.density
    preview = PreviewView(this)
    val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
    root.addView(preview, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
    root.addView(TextView(this).apply {
      text = "Point the camera at the QR code of Settings > Phone (desktop) or Settings > Mobile app (web)"
      setTextColor(Color.WHITE)
      textSize = 15f
      gravity = Gravity.CENTER
      setPadding((24 * dp).toInt(), (48 * dp).toInt(), (24 * dp).toInt(), 0)
    }, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP))
    root.addView(Button(this).apply {
      text = "Cancel"
      isAllCaps = false
      setOnClickListener { finishWith(JSONObject().put("cancelled", true)) }
    }, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM or Gravity.CENTER_HORIZONTAL).apply { bottomMargin = (40 * dp).toInt() })
    setContentView(root)
    if (ContextCompat.checkSelfPermission(this, Manifest.permission.CAMERA) == PackageManager.PERMISSION_GRANTED) start() else permission.launch(Manifest.permission.CAMERA)
  }

  private fun start() {
    val future = ProcessCameraProvider.getInstance(this)
    future.addListener({
      val provider = future.get()
      val shown = Preview.Builder().build().also { it.surfaceProvider = preview.surfaceProvider }
      val scanner = BarcodeScanning.getClient(BarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build())
      val reader = ImageAnalysis.Builder()
        .setTargetResolution(Size(1280, 720))
        .setBackpressureStrategy(ImageAnalysis.STRATEGY_KEEP_ONLY_LATEST)
        .build()
      reader.setAnalyzer(analysis) { proxy ->
        val media = proxy.image
        if (media == null || done) {
          proxy.close()
          return@setAnalyzer
        }
        scanner.process(InputImage.fromMediaImage(media, proxy.imageInfo.rotationDegrees))
          .addOnSuccessListener { codes -> codes.firstOrNull { !it.rawValue.isNullOrEmpty() }?.rawValue?.let { finishWith(JSONObject().put("text", it)) } }
          .addOnCompleteListener { proxy.close() }
      }
      try {
        provider.unbindAll()
        provider.bindToLifecycle(this, CameraSelector.DEFAULT_BACK_CAMERA, shown, reader)
      } catch (e: Exception) {
        finishWith(JSONObject().put("error", "The camera could not start: $e"))
      }
    }, ContextCompat.getMainExecutor(this))
  }

  private fun finishWith(result: JSONObject) {
    runOnUiThread {
      if (done) return@runOnUiThread
      done = true
      NeximusActivity.send("qr", result)
      finish()
    }
  }

  @Deprecated("Back closes the scanner")
  override fun onBackPressed() {
    finishWith(JSONObject().put("cancelled", true))
  }

  override fun onDestroy() {
    analysis.shutdown()
    if (!done) NeximusActivity.send("qr", JSONObject().put("cancelled", true))
    super.onDestroy()
  }
}
