package com.calfaudio.calf_player

import android.app.Activity
import android.content.ContentValues
import android.content.Context
import android.content.Intent
import android.media.MediaCodec
import android.media.MediaExtractor
import android.media.MediaFormat
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Environment
import android.provider.DocumentsContract
import android.provider.MediaStore
import android.provider.OpenableColumns
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.RandomAccessFile
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.Executors

class MainActivity : FlutterActivity() {
    companion object {
        private const val CHANNEL = "com.calfaudio.calf_player/storage"
        private const val PREFS_NAME = "calf_player_prefs"
        private const val KEY_SAVE_TO_PUBLIC = "save_to_public"
        private const val KEY_CUSTOM_TREE_URI = "custom_tree_uri"
        private const val REQ_IMPORT_FILES = 4101
        private const val REQ_PICK_SAVE_FOLDER = 4102

        init {
            System.loadLibrary("calf_core")
        }

        @JvmStatic
        external fun nativeInitAndroidContext(context: Context)
    }

    private var pendingImportResult: MethodChannel.Result? = null
    private var pendingFolderResult: MethodChannel.Result? = null
    private var methodChannel: MethodChannel? = null
    private var initialImportedFile: String? = null
    private val decodeExecutor = Executors.newSingleThreadExecutor()

    override fun onCreate(savedInstanceState: Bundle?) {
        nativeInitAndroidContext(applicationContext)
        super.onCreate(savedInstanceState)
        handleIncomingIntent(intent)
    }

    override fun onDestroy() {
        decodeExecutor.shutdownNow()
        super.onDestroy()
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        val imported = handleIncomingIntent(intent)
        if (imported != null) {
            methodChannel?.invokeMethod("onFileImported", imported)
        }
    }

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        methodChannel = MethodChannel(flutterEngine.dartExecutor.binaryMessenger, CHANNEL)
        methodChannel?.setMethodCallHandler { call, result ->
            when (call.method) {
                "getLibraryDir" -> {
                    result.success(getCalfLibraryDir().absolutePath)
                }
                "getCacheDir" -> {
                    result.success(cacheDir.absolutePath)
                }
                "getInitialFile" -> {
                    val path = initialImportedFile
                    initialImportedFile = null
                    result.success(path)
                }
                "importCalfFiles" -> {
                    if (pendingImportResult != null) {
                        result.error("BUSY", "A file picker is already open", null)
                        return@setMethodCallHandler
                    }
                    pendingImportResult = result
                    val pickIntent = Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                        addCategory(Intent.CATEGORY_OPENABLE)
                        type = "*/*"
                        putExtra(Intent.EXTRA_ALLOW_MULTIPLE, true)
                    }
                    @Suppress("DEPRECATION")
                    startActivityForResult(pickIntent, REQ_IMPORT_FILES)
                }
                "getSaveLocationSettings" -> {
                    val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                    val saveToPublic = prefs.getBoolean(KEY_SAVE_TO_PUBLIC, false)
                    val treeUri = prefs.getString(KEY_CUSTOM_TREE_URI, null)
                    val customLabel = treeUri?.let { formatTreeUriLabel(it) }
                    result.success(
                        mapOf(
                            "saveToPublic" to saveToPublic,
                            "publicLabel" to "Downloads/CALF",
                            "libraryDir" to getCalfLibraryDir().absolutePath,
                            "customTreeUri" to treeUri,
                            "customFolderLabel" to customLabel
                        )
                    )
                }
                "setSaveToPublic" -> {
                    val enabled = call.argument<Boolean>("enabled") ?: false
                    getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                        .edit()
                        .putBoolean(KEY_SAVE_TO_PUBLIC, enabled)
                        .apply()
                    result.success(enabled)
                }
                "pickCustomSaveFolder" -> {
                    if (pendingFolderResult != null) {
                        result.error("BUSY", "A folder picker is already open", null)
                        return@setMethodCallHandler
                    }
                    pendingFolderResult = result
                    val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).apply {
                        addFlags(
                            Intent.FLAG_GRANT_READ_URI_PERMISSION or
                                Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                                Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
                        )
                    }
                    @Suppress("DEPRECATION")
                    startActivityForResult(intent, REQ_PICK_SAVE_FOLDER)
                }
                "clearCustomSaveFolder" -> {
                    getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                        .edit()
                        .remove(KEY_CUSTOM_TREE_URI)
                        .apply()
                    result.success(true)
                }
                "exportToSavedLocation" -> {
                    val sourcePath = call.argument<String>("sourcePath")
                    val filename = call.argument<String>("filename")
                    if (sourcePath.isNullOrEmpty() || filename.isNullOrEmpty()) {
                        result.error("INVALID_ARGS", "sourcePath and filename are required", null)
                        return@setMethodCallHandler
                    }
                    decodeExecutor.execute {
                        try {
                            val exportedTo = exportCalfFile(File(sourcePath), filename)
                            runOnUiThread { result.success(exportedTo) }
                        } catch (e: Exception) {
                            runOnUiThread { result.error("EXPORT_ERROR", e.message ?: "Export failed", null) }
                        }
                    }
                }
                "decodeAudioToWav" -> {
                    val inputPath = call.argument<String>("inputPath")
                    val outputWavPath = call.argument<String>("outputWavPath")
                    if (inputPath.isNullOrEmpty() || outputWavPath.isNullOrEmpty()) {
                        result.error("INVALID_ARGS", "inputPath and outputWavPath are required", null)
                        return@setMethodCallHandler
                    }
                    decodeExecutor.execute {
                        try {
                            val info = decodeAudioFileToWav(inputPath, outputWavPath)
                            runOnUiThread { result.success(info) }
                        } catch (e: Exception) {
                            runOnUiThread { result.error("DECODE_ERROR", e.message ?: "Audio decode failed", null) }
                        }
                    }
                }
                else -> result.notImplemented()
            }
        }
    }

    private fun getCalfLibraryDir(): File {
        val base = getExternalFilesDir(null) ?: filesDir
        return File(base, "calf").apply { mkdirs() }
    }

    private fun formatTreeUriLabel(uriStr: String): String {
        val uri = Uri.parse(uriStr)
        val docId = try {
            DocumentsContract.getTreeDocumentId(uri)
        } catch (_: Exception) {
            uri.lastPathSegment ?: uriStr
        }
        return docId.replace("primary:", "Internal Storage/")
    }

    private fun exportCalfFile(src: File, filename: String): String? {
        if (!src.exists()) return null
        val prefs = getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        val saveToPublic = prefs.getBoolean(KEY_SAVE_TO_PUBLIC, false)
        val treeUriStr = prefs.getString(KEY_CUSTOM_TREE_URI, null)

        if (!treeUriStr.isNullOrEmpty()) {
            val treeUri = Uri.parse(treeUriStr)
            val treeDocId = DocumentsContract.getTreeDocumentId(treeUri)
            val parentDocUri = DocumentsContract.buildDocumentUriUsingTree(treeUri, treeDocId)
            val newDocUri = DocumentsContract.createDocument(
                contentResolver,
                parentDocUri,
                "application/octet-stream",
                filename
            ) ?: throw IllegalStateException("Could not create file in custom folder")
            contentResolver.openOutputStream(newDocUri)?.use { out ->
                FileInputStream(src).use { inp -> inp.copyTo(out) }
            } ?: throw IllegalStateException("Could not open custom folder output stream")
            return "${formatTreeUriLabel(treeUriStr)}/$filename"
        }

        if (!saveToPublic) {
            return null
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val values = ContentValues().apply {
                put(MediaStore.Downloads.DISPLAY_NAME, filename)
                put(MediaStore.Downloads.MIME_TYPE, "application/octet-stream")
                put(MediaStore.Downloads.RELATIVE_PATH, "${Environment.DIRECTORY_DOWNLOADS}/CALF")
                put(MediaStore.Downloads.IS_PENDING, 1)
            }
            val uri = contentResolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
                ?: throw IllegalStateException("Failed to create MediaStore entry in Downloads/CALF")
            try {
                contentResolver.openOutputStream(uri)?.use { out ->
                    FileInputStream(src).use { inp -> inp.copyTo(out) }
                } ?: throw IllegalStateException("Failed to open Downloads/CALF output stream")
                values.clear()
                values.put(MediaStore.Downloads.IS_PENDING, 0)
                contentResolver.update(uri, values, null, null)
            } catch (e: Exception) {
                contentResolver.delete(uri, null, null)
                throw e
            }
            return "Downloads/CALF/$filename"
        } else {
            @Suppress("DEPRECATION")
            val dir = File(Environment.getExternalStoragePublicDirectory(Environment.DIRECTORY_DOWNLOADS), "CALF")
            dir.mkdirs()
            val dst = File(dir, filename)
            FileInputStream(src).use { inp ->
                FileOutputStream(dst).use { out -> inp.copyTo(out) }
            }
            return dst.absolutePath
        }
    }

    private fun decodeAudioFileToWav(inputPath: String, outputWavPath: String): Map<String, Any> {
        val extractor = MediaExtractor()
        var codec: MediaCodec? = null
        try {
            extractor.setDataSource(inputPath)
            var audioTrackIndex = -1
            var inputFormat: MediaFormat? = null
            for (i in 0 until extractor.trackCount) {
                val fmt = extractor.getTrackFormat(i)
                val mime = fmt.getString(MediaFormat.KEY_MIME) ?: continue
                if (mime.startsWith("audio/")) {
                    audioTrackIndex = i
                    inputFormat = fmt
                    break
                }
            }
            if (audioTrackIndex < 0 || inputFormat == null) {
                throw IllegalArgumentException("No audio track found in downloaded media")
            }

            extractor.selectTrack(audioTrackIndex)
            val mime = inputFormat.getString(MediaFormat.KEY_MIME)!!
            var sampleRate = if (inputFormat.containsKey(MediaFormat.KEY_SAMPLE_RATE)) {
                inputFormat.getInteger(MediaFormat.KEY_SAMPLE_RATE)
            } else {
                44100
            }
            var rawChannels = if (inputFormat.containsKey(MediaFormat.KEY_CHANNEL_COUNT)) {
                inputFormat.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
            } else {
                2
            }

            codec = MediaCodec.createDecoderByType(mime)
            codec.configure(inputFormat, null, null, 0)
            codec.start()

            val outFile = File(outputWavPath)
            outFile.parentFile?.mkdirs()

            var totalPcmBytes = 0L
            var outChannels = rawChannels.coerceIn(1, 2)
            val bufferInfo = MediaCodec.BufferInfo()
            var sawInputEOS = false
            var sawOutputEOS = false

            FileOutputStream(outFile).use { fos ->
                // Write 44-byte placeholder WAV header; patched after decode finishes.
                fos.write(ByteArray(44))

                while (!sawOutputEOS) {
                    if (!sawInputEOS) {
                        val inIdx = codec.dequeueInputBuffer(10_000)
                        if (inIdx >= 0) {
                            val inBuf = codec.getInputBuffer(inIdx)!!
                            val sampleSize = extractor.readSampleData(inBuf, 0)
                            if (sampleSize < 0) {
                                codec.queueInputBuffer(inIdx, 0, 0, 0L, MediaCodec.BUFFER_FLAG_END_OF_STREAM)
                                sawInputEOS = true
                            } else {
                                val pts = extractor.sampleTime
                                codec.queueInputBuffer(inIdx, 0, sampleSize, pts, 0)
                                extractor.advance()
                            }
                        }
                    }

                    val outIdx = codec.dequeueOutputBuffer(bufferInfo, 10_000)
                    when {
                        outIdx >= 0 -> {
                            val outBuf = codec.getOutputBuffer(outIdx)
                            if (outBuf != null && bufferInfo.size > 0) {
                                outBuf.position(bufferInfo.offset)
                                outBuf.limit(bufferInfo.offset + bufferInfo.size)
                                val chunk = ByteArray(bufferInfo.size)
                                outBuf.get(chunk)

                                if (rawChannels > 2) {
                                    // Downmix/keep first 2 channels (16-bit LE PCM)
                                    val frameBytes = rawChannels * 2
                                    val numFrames = chunk.size / frameBytes
                                    val stereo = ByteArray(numFrames * 4)
                                    for (f in 0 until numFrames) {
                                        val srcOff = f * frameBytes
                                        val dstOff = f * 4
                                        stereo[dstOff] = chunk[srcOff]
                                        stereo[dstOff + 1] = chunk[srcOff + 1]
                                        stereo[dstOff + 2] = chunk[srcOff + 2]
                                        stereo[dstOff + 3] = chunk[srcOff + 3]
                                    }
                                    fos.write(stereo)
                                    totalPcmBytes += stereo.size
                                } else {
                                    fos.write(chunk)
                                    totalPcmBytes += chunk.size
                                }
                            }
                            codec.releaseOutputBuffer(outIdx, false)
                            if ((bufferInfo.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0) {
                                sawOutputEOS = true
                            }
                        }
                        outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED -> {
                            val fmt = codec.outputFormat
                            if (fmt.containsKey(MediaFormat.KEY_SAMPLE_RATE)) {
                                sampleRate = fmt.getInteger(MediaFormat.KEY_SAMPLE_RATE)
                            }
                            if (fmt.containsKey(MediaFormat.KEY_CHANNEL_COUNT)) {
                                rawChannels = fmt.getInteger(MediaFormat.KEY_CHANNEL_COUNT)
                                outChannels = rawChannels.coerceIn(1, 2)
                            }
                        }
                    }
                }
            }

            if (totalPcmBytes <= 0L) {
                throw IllegalStateException("Decoded audio was empty")
            }

            writeWavHeader(outFile, totalPcmBytes, sampleRate, outChannels, 16)
            return mapOf(
                "sampleRate" to sampleRate,
                "channels" to outChannels,
                "pcmBytes" to totalPcmBytes
            )
        } finally {
            try {
                codec?.stop()
            } catch (_: Exception) {
            }
            try {
                codec?.release()
            } catch (_: Exception) {
            }
            extractor.release()
        }
    }

    private fun writeWavHeader(
        file: File,
        totalAudioLen: Long,
        sampleRate: Int,
        channels: Int,
        bitsPerSample: Int
    ) {
        val byteRate = sampleRate * channels * (bitsPerSample / 8)
        val blockAlign = channels * (bitsPerSample / 8)
        val totalDataLen = totalAudioLen + 36
        val header = ByteBuffer.allocate(44).order(ByteOrder.LITTLE_ENDIAN).apply {
            put("RIFF".toByteArray(Charsets.US_ASCII))
            putInt(totalDataLen.toInt())
            put("WAVE".toByteArray(Charsets.US_ASCII))
            put("fmt ".toByteArray(Charsets.US_ASCII))
            putInt(16) // PCM fmt chunk size
            putShort(1) // AudioFormat = PCM
            putShort(channels.toShort())
            putInt(sampleRate)
            putInt(byteRate)
            putShort(blockAlign.toShort())
            putShort(bitsPerSample.toShort())
            put("data".toByteArray(Charsets.US_ASCII))
            putInt(totalAudioLen.toInt())
        }.array()

        RandomAccessFile(file, "rw").use { raf ->
            raf.seek(0)
            raf.write(header)
        }
    }

    private fun handleIncomingIntent(intent: Intent?): String? {
        if (intent?.action == Intent.ACTION_VIEW) {
            val uri = intent.data ?: return null
            val path = copyUriToLibrary(uri)
            if (path != null) {
                initialImportedFile = path
            }
            return path
        }
        return null
    }

    @Deprecated("Deprecated in Java")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        super.onActivityResult(requestCode, resultCode, data)

        if (requestCode == REQ_PICK_SAVE_FOLDER) {
            val result = pendingFolderResult ?: return
            pendingFolderResult = null
            if (resultCode != Activity.RESULT_OK || data?.data == null) {
                result.success(null)
                return
            }
            val treeUri = data.data!!
            try {
                contentResolver.takePersistableUriPermission(
                    treeUri,
                    Intent.FLAG_GRANT_READ_URI_PERMISSION or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
                )
            } catch (_: Exception) {
            }
            getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
                .edit()
                .putString(KEY_CUSTOM_TREE_URI, treeUri.toString())
                .apply()
            result.success(
                mapOf(
                    "customTreeUri" to treeUri.toString(),
                    "customFolderLabel" to formatTreeUriLabel(treeUri.toString())
                )
            )
            return
        }

        if (requestCode != REQ_IMPORT_FILES) return
        val result = pendingImportResult ?: return
        pendingImportResult = null

        if (resultCode != Activity.RESULT_OK || data == null) {
            result.success(emptyList<String>())
            return
        }

        val uris = mutableListOf<Uri>()
        val clip = data.clipData
        if (clip != null) {
            for (i in 0 until clip.itemCount) {
                clip.getItemAt(i).uri?.let { uris.add(it) }
            }
        } else {
            data.data?.let { uris.add(it) }
        }

        val imported = mutableListOf<String>()
        for (uri in uris) {
            copyUriToLibrary(uri)?.let { imported.add(it) }
        }
        result.success(imported)
    }

    private fun copyUriToLibrary(uri: Uri): String? {
        val displayName = resolveDisplayName(uri) ?: "track_${System.currentTimeMillis()}.calf"
        val safeName = displayName.replace(Regex("[^a-zA-Z0-9._ -]"), "_")
        if (!safeName.lowercase().endsWith(".calf")) {
            return null
        }
        val dst = File(getCalfLibraryDir(), safeName)
        return try {
            contentResolver.openInputStream(uri)?.use { input ->
                FileOutputStream(dst).use { output ->
                    input.copyTo(output)
                }
            } ?: return null
            dst.absolutePath
        } catch (_: Exception) {
            null
        }
    }

    private fun resolveDisplayName(uri: Uri): String? {
        contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { cursor ->
            if (cursor.moveToFirst()) {
                val idx = cursor.getColumnIndex(OpenableColumns.DISPLAY_NAME)
                if (idx >= 0) return cursor.getString(idx)
            }
        }
        return uri.lastPathSegment?.substringAfterLast('/')
    }
}
