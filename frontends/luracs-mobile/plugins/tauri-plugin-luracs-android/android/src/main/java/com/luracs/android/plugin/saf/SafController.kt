package com.luracs.android.plugin.saf

import android.app.Activity
import android.content.ClipData
import android.content.Intent
import android.net.Uri
import android.provider.OpenableColumns
import android.webkit.MimeTypeMap
import androidx.activity.result.ActivityResult
import androidx.core.content.FileProvider
import app.tauri.annotation.InvokeArg
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSArray
import app.tauri.plugin.JSObject
import com.luracs.android.plugin.ActivityCallbackId
import com.luracs.android.plugin.PluginHost
import org.json.JSONObject
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.OutputStream
import java.util.ArrayList
import java.util.LinkedHashSet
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

@InvokeArg
class ExportFileToSafArgs {
    var srcPath: String = ""
    var suggestedName: String = ""
    var mimeType: String = "application/octet-stream"
}

@InvokeArg
class PickMultipleFilesArgs {
    var mimeTypes: List<String> = emptyList()
}

@InvokeArg
class ShareFilesArgs {
    var paths: List<String> = emptyList()
    var mimeType: String = "*/*"
    var title: String = "Share"
}

internal data class ImportedSafFileData(
    val uri: String,
    val displayName: String,
    val localPath: String,
    val sizeBytes: Long,
    val mimeType: String?
) {
    fun toJSObject(): JSObject {
        val obj = JSObject()
        obj.put("uri", uri)
        obj.put("displayName", displayName)
        obj.put("localPath", localPath)
        obj.put("sizeBytes", sizeBytes)
        if (mimeType != null) {
            obj.put("mimeType", mimeType)
        } else {
            obj.put("mimeType", JSONObject.NULL)
        }
        return obj
    }
}

internal class SafController(
    private val activity: Activity,
    private val ioExecutor: ExecutorService,
    private val host: PluginHost
) {

    companion object {
        private const val COPY_BUFFER_BYTES = 64 * 1024
        private const val SAF_IMPORTS_DIR = "saf_imports"
        private const val FILE_PROVIDER_SUFFIX = ".luracs.fileprovider"
        private const val MAX_STEM_LENGTH = 120
    }

    private val pendingSaveBytes = AtomicReference<ByteArray?>(null)
    private val pendingExportSrcPath = AtomicReference<String?>(null)
    private val fileReservationLock = Any()

    private fun queryDocumentMetadata(uri: Uri): Pair<String, Long?> {
        var displayName = uri.lastPathSegment
            ?.substringAfterLast('/')
            ?.substringAfterLast(':')
            ?.ifBlank { null }
            ?: "document"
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
                        val candidate = cursor.getString(nameIdx)
                        if (!candidate.isNullOrBlank()) {
                            displayName = candidate
                        }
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

    private fun sanitizeFilename(rawName: String, mimeType: String?): String {
        val leaf = rawName
            .substringAfterLast('/')
            .substringAfterLast('\\')
            .substringAfterLast(':')
        val cleaned = buildString(leaf.length) {
            for (ch in leaf) {
                if (ch.isLetterOrDigit() || ch == '.' || ch == '_' || ch == '-') {
                    append(ch)
                } else {
                    append('_')
                }
            }
        }.trimStart('.', '_').trimEnd('.', ' ')

        var base = cleaned.ifBlank { "imported_file" }
        if (!base.contains('.') && !mimeType.isNullOrBlank()) {
            val ext = MimeTypeMap.getSingleton().getExtensionFromMimeType(mimeType)
            if (!ext.isNullOrBlank()) {
                base = "$base.$ext"
            }
        }

        val dotIdx = base.lastIndexOf('.')
        return if (dotIdx > 0) {
            val stem = base.substring(0, dotIdx).take(MAX_STEM_LENGTH).ifBlank { "imported_file" }
            val ext = base.substring(dotIdx)
            "$stem$ext"
        } else {
            base.take(MAX_STEM_LENGTH)
        }
    }

    private fun reserveCollisionSafeFile(dir: File, sanitizedName: String): File {
        synchronized(fileReservationLock) {
            if (!dir.exists() && !dir.mkdirs() && !dir.exists()) {
                throw IllegalStateException("Unable to create cache directory: ${dir.absolutePath}")
            }
            val dotIdx = sanitizedName.lastIndexOf('.')
            val stem = if (dotIdx > 0) sanitizedName.substring(0, dotIdx) else sanitizedName
            val ext = if (dotIdx > 0) sanitizedName.substring(dotIdx) else ""

            var candidate = File(dir, sanitizedName)
            var counter = 1
            while (candidate.exists() || !candidate.createNewFile()) {
                candidate = File(dir, "${stem}_${counter}${ext}")
                counter++
            }
            return candidate
        }
    }

    private fun openSafWriteStream(uri: Uri): OutputStream {
        return try {
            activity.contentResolver.openOutputStream(uri, "wt")
                ?: throw IllegalStateException("Unable to open output stream for $uri")
        } catch (_: IllegalArgumentException) {
            activity.contentResolver.openOutputStream(uri)
                ?: throw IllegalStateException("Unable to open output stream for $uri")
        } catch (_: UnsupportedOperationException) {
            activity.contentResolver.openOutputStream(uri)
                ?: throw IllegalStateException("Unable to open output stream for $uri")
        }
    }

    internal fun importUriToCacheSubdir(uri: Uri, subdir: String): ImportedSafFileData {
        val (displayName, _) = queryDocumentMetadata(uri)
        val resolvedMime = activity.contentResolver.getType(uri)
        val safeName = sanitizeFilename(displayName, resolvedMime)
        val destDir = File(activity.cacheDir, subdir)
        val destFile = reserveCollisionSafeFile(destDir, safeName)

        try {
            val input = activity.contentResolver.openInputStream(uri)
                ?: if (uri.scheme == "file" && !uri.path.isNullOrEmpty()) {
                    FileInputStream(File(uri.path!!))
                } else {
                    throw IllegalStateException("Unable to open input stream for $uri")
                }

            var totalCopied = 0L
            input.use { src ->
                FileOutputStream(destFile).use { dst ->
                    val buf = ByteArray(COPY_BUFFER_BYTES)
                    while (true) {
                        val n = src.read(buf)
                        if (n <= 0) break
                        dst.write(buf, 0, n)
                        totalCopied += n.toLong()
                    }
                    dst.flush()
                }
            }

            return ImportedSafFileData(
                uri = uri.toString(),
                displayName = displayName,
                localPath = destFile.absolutePath,
                sizeBytes = totalCopied,
                mimeType = resolvedMime
            )
        } catch (e: Exception) {
            destFile.delete()
            throw e
        }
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

    fun pickMultipleFiles(invoke: Invoke) {
        val args = invoke.parseArgs(PickMultipleFilesArgs::class.java)
        val mimes = args.mimeTypes.map { it.trim() }.filter { it.isNotEmpty() }
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
            type = if (mimes.size == 1) mimes[0] else "*/*"
            if (mimes.size > 1) {
                putExtra(Intent.EXTRA_MIME_TYPES, mimes.toTypedArray())
            }
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION)
        }
        host.launchActivityForResult(invoke, intent, ActivityCallbackId.PICK_MULTIPLE_FILES)
    }

    fun onPickMultipleFilesResult(invoke: Invoke, result: ActivityResult) {
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("File selection cancelled")
            return
        }
        val data = result.data
        val uris = LinkedHashSet<Uri>()
        data?.clipData?.let { clip ->
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i)?.uri?.let { uris.add(it) }
            }
        }
        if (uris.isEmpty()) {
            data?.data?.let { uris.add(it) }
        }
        if (uris.isEmpty()) {
            invoke.reject("No document URIs returned")
            return
        }

        for (uri in uris) {
            try {
                activity.contentResolver.takePersistableUriPermission(
                    uri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION
                )
            } catch (_: SecurityException) {
                // Transient URI grant remains valid while copying.
            }
        }

        ioExecutor.execute {
            try {
                val filesArray = JSArray()
                for (uri in uris) {
                    val imported = importUriToCacheSubdir(uri, SAF_IMPORTS_DIR)
                    filesArray.put(imported.toJSObject())
                }
                val ret = JSObject()
                ret.put("files", filesArray)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to import selected SAF files: ${e.message}")
            }
        }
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
                        val buf = ByteArray(COPY_BUFFER_BYTES)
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
                openSafWriteStream(uri).use { stream ->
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

    fun exportFileToSaf(invoke: Invoke) {
        val args = invoke.parseArgs(ExportFileToSafArgs::class.java)
        if (args.srcPath.isBlank()) {
            invoke.reject("srcPath is required")
            return
        }
        val srcFile = File(args.srcPath)
        if (!srcFile.exists() || !srcFile.isFile) {
            invoke.reject("Source file does not exist: ${args.srcPath}")
            return
        }
        val mime = args.mimeType.ifBlank { "application/octet-stream" }
        val suggested = args.suggestedName.ifBlank {
            srcFile.name.ifBlank { "luracs-export.bin" }
        }
        pendingExportSrcPath.set(srcFile.absolutePath)

        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mime
            putExtra(Intent.EXTRA_TITLE, suggested)
        }
        host.launchActivityForResult(invoke, intent, ActivityCallbackId.EXPORT_FILE)
    }

    fun onExportFileResult(invoke: Invoke, result: ActivityResult) {
        val srcPath = pendingExportSrcPath.getAndSet(null)
        if (result.resultCode != Activity.RESULT_OK) {
            invoke.reject("Export cancelled")
            return
        }
        val uri = result.data?.data
        if (uri == null || srcPath == null) {
            invoke.reject("No destination URI returned")
            return
        }

        ioExecutor.execute {
            try {
                val srcFile = File(srcPath)
                if (!srcFile.exists() || !srcFile.isFile) {
                    throw IllegalStateException("Source file missing at export time: $srcPath")
                }
                var bytesWritten = 0L
                FileInputStream(srcFile).use { input ->
                    openSafWriteStream(uri).use { output ->
                        val buf = ByteArray(COPY_BUFFER_BYTES)
                        while (true) {
                            val n = input.read(buf)
                            if (n <= 0) break
                            output.write(buf, 0, n)
                            bytesWritten += n.toLong()
                        }
                        output.flush()
                    }
                }
                val (displayName, _) = queryDocumentMetadata(uri)
                val ret = JSObject()
                ret.put("uri", uri.toString())
                ret.put("display_name", displayName)
                ret.put("bytes_written", bytesWritten)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to export binary file via SAF: ${e.message}")
            }
        }
    }

    fun shareFiles(invoke: Invoke) {
        val args = invoke.parseArgs(ShareFilesArgs::class.java)
        if (args.paths.isEmpty()) {
            invoke.reject("At least one file path is required to share")
            return
        }

        val authority = "${activity.packageName}${FILE_PROVIDER_SUFFIX}"
        val uris = ArrayList<Uri>(args.paths.size)
        try {
            for (rawPath in args.paths) {
                if (rawPath.isBlank()) {
                    invoke.reject("Share file path must not be blank")
                    return
                }
                var shareFile = File(rawPath)
                if (!shareFile.exists() || !shareFile.isFile) {
                    invoke.reject("File to share does not exist: $rawPath")
                    return
                }
                val canonical = shareFile.canonicalPath
                val cacheRoot = activity.cacheDir.canonicalPath
                val filesRoot = activity.filesDir.canonicalPath
                if (!canonical.startsWith(cacheRoot) && !canonical.startsWith(filesRoot)) {
                    val stagingDir = File(activity.cacheDir, "shared_exports").apply { mkdirs() }
                    val dest = File(stagingDir, shareFile.name)
                    shareFile.copyTo(dest, overwrite = true)
                    shareFile = dest
                }
                val contentUri = FileProvider.getUriForFile(activity, authority, shareFile)
                uris.add(contentUri)
            }
        } catch (e: Exception) {
            invoke.reject("Failed to create FileProvider URI for share: ${e.message}")
            return
        }

        val mime = args.mimeType.ifBlank { "*/*" }
        val chooserTitle = args.title.ifBlank { "Share" }
        val clip = ClipData.newRawUri("", uris[0]).apply {
            for (i in 1 until uris.size) {
                addItem(ClipData.Item(uris[i]))
            }
        }

        val sendIntent = if (uris.size == 1) {
            Intent(Intent.ACTION_SEND).apply {
                type = mime
                putExtra(Intent.EXTRA_STREAM, uris[0])
                clipData = clip
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        } else {
            Intent(Intent.ACTION_SEND_MULTIPLE).apply {
                type = mime
                putParcelableArrayListExtra(Intent.EXTRA_STREAM, uris)
                clipData = clip
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
        }

        val chooser = Intent.createChooser(sendIntent, chooserTitle).apply {
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }

        host.runOnMainThread {
            try {
                activity.startActivity(chooser)
                val ret = JSObject()
                ret.put("shared", true)
                invoke.resolve(ret)
            } catch (e: Exception) {
                invoke.reject("Failed to launch Android share sheet: ${e.message}")
            }
        }
    }
}
