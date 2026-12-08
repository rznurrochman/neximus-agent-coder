package id.neximus.agentcoder

import android.net.Uri
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import io.flutter.plugin.common.MethodChannel
import java.io.File

/**
 * A folder of the phone uploaded whole to a Workspace folder (the "neximus/native" methods `pickFolder` and
 * `copyContent`): the Storage Access Framework's folder picker (no storage permission), its files listed with their
 * paths inside it, and each copied to the app's cache only while it is uploaded.
 *
 * Made as a field of the activity: its result launcher must be registered before the activity starts.
 */
class FolderPicker(private val activity: ComponentActivity) {
  private var pending: MethodChannel.Result? = null
  private val main = Handler(Looper.getMainLooper())

  private val launcher = activity.registerForActivityResult(ActivityResultContracts.OpenDocumentTree()) { uri ->
    val r = pending
    pending = null
    if (uri == null) {
      r?.success(null)
      return@registerForActivityResult
    }
    // (a big folder takes a while to list: off the UI thread)
    Thread {
      val out = try { list(uri) } catch (e: Exception) { hashMapOf<String, Any>("error" to (e.message ?: e.toString())) }
      main.post { r?.success(out) }
    }.start()
  }

  /** Shows the picker; answers {name, files: [{uri, rel, size}], truncated} or null (nothing chosen). */
  fun pick(result: MethodChannel.Result) {
    if (pending != null) {
      result.error("busy", "A folder is being chosen already.", null)
      return
    }
    pending = result
    try {
      launcher.launch(null)
    } catch (e: Exception) {
      pending = null
      result.error("picker", e.message, null)
    }
  }

  /** Copies a picked file (content://) to [dest]: its size, or -1 when it cannot be read. */
  fun copy(uri: String, dest: String, result: MethodChannel.Result) {
    Thread {
      val n = try {
        val f = File(dest)
        f.parentFile?.mkdirs()
        activity.contentResolver.openInputStream(Uri.parse(uri))?.use { input -> f.outputStream().use { input.copyTo(it, 256 * 1024) } } ?: -1L
      } catch (e: Exception) {
        -1L
      }
      main.post { result.success(n) }
    }.start()
  }

  private fun list(tree: Uri): HashMap<String, Any> {
    val rootId = DocumentsContract.getTreeDocumentId(tree)
    val files = ArrayList<HashMap<String, Any>>()
    val truncated = walk(tree, rootId, "", files, 0)
    return hashMapOf("name" to (nameOf(tree, rootId) ?: "folder"), "files" to files, "truncated" to truncated)
  }

  private fun nameOf(tree: Uri, id: String): String? =
    activity.contentResolver.query(DocumentsContract.buildDocumentUriUsingTree(tree, id), arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)?.use { c ->
      if (c.moveToFirst()) c.getString(0) else null
    }

  /** Lists the files under [id] (depth first); true when it stopped at the limit. */
  private fun walk(tree: Uri, id: String, prefix: String, out: ArrayList<HashMap<String, Any>>, depth: Int): Boolean {
    if (depth > MAX_DEPTH) return true
    val cols = arrayOf(
      DocumentsContract.Document.COLUMN_DOCUMENT_ID,
      DocumentsContract.Document.COLUMN_DISPLAY_NAME,
      DocumentsContract.Document.COLUMN_MIME_TYPE,
      DocumentsContract.Document.COLUMN_SIZE,
    )
    val dirs = ArrayList<Pair<String, String>>()
    activity.contentResolver.query(DocumentsContract.buildChildDocumentsUriUsingTree(tree, id), cols, null, null, null)?.use { c ->
      while (c.moveToNext()) {
        val child = c.getString(0) ?: continue
        val name = (c.getString(1) ?: continue).replace('/', '_')
        if (c.getString(2) == DocumentsContract.Document.MIME_TYPE_DIR) {
          dirs.add(child to "$prefix$name/")
        } else {
          if (out.size >= MAX_FILES) return true
          out.add(hashMapOf("uri" to DocumentsContract.buildDocumentUriUsingTree(tree, child).toString(), "rel" to "$prefix$name", "size" to (if (c.isNull(3)) 0L else c.getLong(3))))
        }
      }
    }
    for ((child, path) in dirs) {
      if (walk(tree, child, path, out, depth + 1)) return true
    }
    return false
  }

  companion object {
    const val MAX_FILES = 20000
    const val MAX_DEPTH = 64
  }
}
