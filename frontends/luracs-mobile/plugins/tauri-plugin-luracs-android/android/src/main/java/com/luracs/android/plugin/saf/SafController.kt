package com.luracs.android.plugin.saf

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import androidx.activity.result.ActivityResult
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import com.luracs.android.plugin.ActivityCallbackId
import com.luracs.android.plugin.PluginHost
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.util.concurrent.ExecutorService
import java.util.concurrent.atomic.AtomicReference

@InvokeArg
class PickFileArgs {
    var mime_type: String = "*/*"
}

@InvokeArg
class CopyContentUriArgs {
    var uri: String = ""
    var dest_path: String = ""
}

@InvokeArg
class SaveFileWithSafArgs {
    var suggested_name: String = "luracs-export.txt"
    var mime_type: String = "text/plain"
    var content: String = ""
}

internal class SafController(
    private val activity: Activity,
    private val ioExecutor: ExecutorService,
    private val host: PluginHost
) {

    private val pendingSaveBytes = AtomicReference<ByteArray?>(null)

    private fun queryDocumentMetadata(uri: Uri): Pair<String, Long?> {
        var displayName = uri.lastPathSegment?.substringAfterLast('/') ?: "document"
        var sizeBytes: Long? = null
        try {
            activity.contentResolver.query(
                uri,
                arrayOf(OpenableColumns.DISPLAY_NAME, OpenableColumns.SIZE),
                null,
                null,
                null
            )?.use { cursor ->
                if (cursor.moveToFirst()) {
                    val nameIdx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                    if (nameIdx >= 0 && !cursor.isNull(nameIdx)) {
                        displayName = cursor.getString(nameIdx)
                    }
                    val sizeIdx = cursor.getColumnIndex(OpenableColumns.SIZE)
                    if (sizeIdx >= 0 && !cursor.isNull(sizeIdx)) {
                        sizeBytes = cursor.getLong(sizeIdx)
                    }
                }
            }
        } catch (_: Exception) {
            // Fall back to URI segment if provider doesn't expose OpenableColumns.
        }
        return Pair(displayName, sizeBytes)
    }

    fun pickFile(invoke: Invoke) {
        val args = invoke.parseArgs(PickFileArgs::class.java)
        val mime = args.mime_type.ifBlank { "*/*" }
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mime
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
        host.launchActivityForResult(invoke, intent, ActivityCallbackId.PICK_FILE)
    }

    fun onPickFileResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("File selection cancelled")
            return
        }
        val uri = result.data?.data
        if (uri == null) {
            invoke.reject("No document URI returned")
            return
        }
        try {
            activity.contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION
            )
        } catch (_: SecurityException) {
            // Not all document providers support persistable grants; transient grant still works.
        }

        val (displayName, sizeBytes) = queryDocumentMetadata(uri)
        val resolvedMime = activity.contentResolver.getType(uri)

        val ret = JSObject()
        ret.put("uri", uri.toString())
        ret.put("display_name", displayName)
        if (sizeBytes != null) ret.put("size_bytes", sizeBytes) else ret.put("size_bytes", JSONObject.NULL)
        if (resolvedMime != null) ret.put("mime_type", resolvedMime) else ret.put("mime_type", JSONObject.NULL)
        invoke.resolve(ret)
    }

    fun copyContentUriToPath(invoke: Invoke) {
        val args = invoke.parseArgs(CopyContentUriArgs::class.java)
        if (args.uri.isBlank() || args.dest_path.isBlank()) {
            invoke.reject("uri and dest_path are required")
            return
        }
        ioExecutor.execute {
            try {
                val uri = Uri.parse(args.uri)
                val destFile = File(args.dest_path)
                destFile.parentFile?.mkdirs()

                val input = activity.contentResolver.openInputStream(uri)
                    ?: throw IllegalStateException("Unable to open input stream for $uri")

                var totalCopied = 0L
                input.use { src ->
                    FileOutputStream(destFile).use { dst ->
                        val buf = ByteArray(64 * 1024)
                        while (true) {
                            val n = src.read(buf)
                            if (n <= 0) break
                            dst.write(buf, 0, n)
                            totalCopied += n.toLong()
                        }
                        dst.flush()
                    }
                }

                val ret = JSObject()
                ret.put("dest_path", destFile.absolutePath)
                ret.put("bytes_copied", totalCopied)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to copy SAF URI: ${e.message}")
            }
        }
    }

    fun saveFileWithSaf(invoke: Invoke) {
        val args = invoke.parseArgs(SaveFileWithSafArgs::class.java)
        val mime = args.mime_type.ifBlank { "application/octet-stream" }
        val suggested = args.suggested_name.ifBlank { "luracs-export.txt" }
        pendingSaveBytes.set(args.content.toByteArray(Charsets.UTF_8))

        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mime
            putExtra(Intent.EXTRA_TITLE, suggested)
        }
        host.launchActivityForResult(invoke, intent, ActivityCallbackId.SAVE_FILE)
    }

    fun onSaveFileResult(invoke: Invoke, result: ActivityResult) {
        val payload = pendingSaveBytes.getAndSet(null)
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("Save cancelled")
            return
        }
        val uri = result.data?.data
        if (uri == null || payload == null) {
            invoke.reject("No destination URI returned")
            return
        }

        ioExecutor.execute {
            try {
                val out = activity.contentResolver.openOutputStream(uri, "wt")
                    ?: throw IllegalStateException("Unable to open output stream for $uri")
                out.use { stream ->
                    stream.write(payload)
                    stream.flush()
                }
                val (displayName, _) = queryDocumentMetadata(uri)
                val ret = JSObject()
                ret.put("uri", uri.toString())
                ret.put("display_name", displayName)
                ret.put("bytes_written", payload.size.toLong())
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to write SAF document: ${e.message}")
            }
        }
    }
}
