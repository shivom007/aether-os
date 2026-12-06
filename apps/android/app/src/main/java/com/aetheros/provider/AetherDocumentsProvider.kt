package com.aetheros.provider

import android.content.Context
import android.content.res.AssetFileDescriptor
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Point
import android.os.CancellationSignal
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelFileDescriptor
import android.os.ProxyFileDescriptorCallback
import android.os.storage.StorageManager
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.system.ErrnoException
import android.system.OsConstants
import android.webkit.MimeTypeMap
import com.aetheros.R
import com.aetheros.nativebridge.AetherEngineJson
import com.aetheros.nativebridge.AetherNativeBridge
import com.aetheros.nativebridge.AndroidKeystoreKeyProvider
import com.aetheros.nativebridge.EngineDirectory
import com.aetheros.nativebridge.EngineFile
import com.aetheros.nativebridge.EngineFolder
import com.aetheros.nativebridge.EngineInfo
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.SafStreamHandle
import com.aetheros.nativebridge.SafWriteHandle
import java.io.File
import java.io.FileNotFoundException
import java.time.Instant
import java.util.UUID
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong

class AetherDocumentsProvider : DocumentsProvider() {

    private data class PendingSafDocument(
        val docId: String,
        val volumeId: String,
        val parentFolderId: Long,
        val parentDocumentId: String,
        val displayName: String,
        val mimeType: String,
        val writtenBytes: AtomicLong = AtomicLong(0L),
        val activeHandle: AtomicLong = AtomicLong(-1L),
        val createdAtMs: Long = System.currentTimeMillis()
    )

    private lateinit var ioThread: HandlerThread
    private lateinit var ioHandler: Handler
    private val pendingDocs = ConcurrentHashMap<String, PendingSafDocument>()
    private val folderParents = ConcurrentHashMap<Long, Long>()

    override fun onCreate(): Boolean {
        ioThread = HandlerThread("AetherSafIo").apply { start() }
        ioHandler = Handler(ioThread.looper)
        context?.let { ctx ->
            runCatching { File(ctx.cacheDir, "saf_staging").deleteRecursively() }
            runCatching { File(ctx.cacheDir, "saf_thumbs").deleteRecursively() }
        }
        return true
    }

    override fun shutdown() {
        if (::ioThread.isInitialized) {
            ioThread.quitSafely()
        }
        super.shutdown()
    }

    private fun ensureEngineReady(ctx: Context): Boolean {
        val alreadyUp = AetherEngineJson.parseResult<EngineInfo>(
            AetherNativeBridge.nativeEngineInfo()
        ).isSuccess
        if (alreadyUp) return true
        return runCatching {
            val dbPath = File(ctx.filesDir, "aether.db").absolutePath
            val localRoot = File(ctx.filesDir, "local_storage").absolutePath
            val key = AndroidKeystoreKeyProvider(ctx).getOrCreateWrappingKey()
            AetherEngineJson.parseResult<EngineInfo>(
                AetherNativeBridge.nativeInit(dbPath, localRoot, key, AetherEngineJson.defaultDeviceName())
            ).isSuccess
        }.getOrDefault(false)
    }

    override fun queryRoots(projection: Array<out String>?): Cursor {
        val cols = projection ?: DEFAULT_ROOT_PROJECTION
        val cursor = MatrixCursor(cols)
        val ctx = context ?: return cursor
        if (!ensureEngineReady(ctx)) return cursor

        val volumes = AetherEngineJson.parseWithType<List<EngineVolume>>(
            AetherNativeBridge.nativeListVolumes(),
            AetherEngineJson.listVolumesType()
        ).getOrElse { emptyList() }

        for (vol in volumes) {
            if (!vol.unlocked || !SafMountStore.isMounted(ctx, vol.id)) continue
            cursor.newRow().apply {
                add(Root.COLUMN_ROOT_ID, vol.id)
                add(Root.COLUMN_DOCUMENT_ID, rootDocId(vol.id))
                add(Root.COLUMN_TITLE, vol.name)
                add(Root.COLUMN_SUMMARY, "Aether-OS Encrypted Vault")
                add(Root.COLUMN_ICON, R.mipmap.ic_launcher)
                add(Root.COLUMN_MIME_TYPES, "*/*")
                add(
                    Root.COLUMN_FLAGS,
                    Root.FLAG_SUPPORTS_CREATE or Root.FLAG_SUPPORTS_IS_CHILD
                )
            }
        }
        return cursor
    }

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val cols = projection ?: DEFAULT_DOCUMENT_PROJECTION
        val cursor = MatrixCursor(cols)
        val ctx = context ?: throw FileNotFoundException("Missing provider context")
        if (!ensureEngineReady(ctx)) throw FileNotFoundException("Engine unavailable")

        pendingDocs[documentId]?.let { pending ->
            includePendingRow(cursor, pending)
            return cursor
        }

        when {
            documentId.startsWith("vol:") -> {
                val volumeId = documentId.removePrefix("vol:")
                val vol = listVolumes().firstOrNull { it.id == volumeId && it.unlocked }
                    ?: throw FileNotFoundException("Vault locked or missing: $volumeId")
                cursor.newRow().apply {
                    add(Document.COLUMN_DOCUMENT_ID, documentId)
                    add(Document.COLUMN_DISPLAY_NAME, vol.name)
                    add(Document.COLUMN_MIME_TYPE, Document.MIME_TYPE_DIR)
                    add(Document.COLUMN_SIZE, 0L)
                    add(Document.COLUMN_LAST_MODIFIED, parseIsoMs(vol.updatedAt))
                    add(Document.COLUMN_FLAGS, Document.FLAG_DIR_SUPPORTS_CREATE)
                }
            }
            documentId.startsWith("dir:") -> {
                val parts = documentId.split(":", limit = 4)
                if (parts.size != 4) throw FileNotFoundException("Invalid dir docId: $documentId")
                val volumeId = parts[1]
                val parentId = parts[2].toLongOrNull() ?: -1L
                val folderId = parts[3].toLongOrNull()
                    ?: throw FileNotFoundException("Invalid folderId: $documentId")
                val dir = listDir(volumeId, parentId)
                val folder = dir.folders.firstOrNull { it.id == folderId }
                    ?: throw FileNotFoundException("Folder not found: $documentId")
                includeFolderRow(cursor, volumeId, parentId, folder)
            }
            documentId.startsWith("file:") -> {
                val parts = documentId.split(":", limit = 4)
                if (parts.size != 4) throw FileNotFoundException("Invalid file docId: $documentId")
                val volumeId = parts[1]
                val parentId = parts[2].toLongOrNull() ?: -1L
                val fileId = parts[3].toLongOrNull()
                    ?: throw FileNotFoundException("Invalid fileId: $documentId")
                val dir = listDir(volumeId, parentId)
                val file = dir.files.firstOrNull { it.id == fileId }
                    ?: throw FileNotFoundException("File not found: $documentId")
                includeFileRow(cursor, volumeId, parentId, file)
            }
            else -> throw FileNotFoundException("Unknown documentId: $documentId")
        }
        return cursor
    }

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?
    ): Cursor {
        val cols = projection ?: DEFAULT_DOCUMENT_PROJECTION
        val cursor = MatrixCursor(cols)
        val ctx = context ?: return cursor
        if (!ensureEngineReady(ctx)) return cursor

        val (volumeId, folderId) = parseParentLocation(parentDocumentId)
            ?: throw FileNotFoundException("Not a folder documentId: $parentDocumentId")

        val vol = listVolumes().firstOrNull { it.id == volumeId && it.unlocked }
            ?: return cursor

        val dir = listDir(vol.id, folderId)
        for (folder in dir.folders) {
            folderParents[folder.id] = folderId
            includeFolderRow(cursor, vol.id, folderId, folder)
        }
        for (file in dir.files) {
            includeFileRow(cursor, vol.id, folderId, file)
        }
        for (pending in pendingDocs.values) {
            if (pending.volumeId == vol.id && pending.parentFolderId == folderId) {
                includePendingRow(cursor, pending)
            }
        }
        return cursor
    }

    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        if (parentDocumentId == documentId) return false
        val parentVol = extractVolumeId(parentDocumentId) ?: return false
        val childVol = extractVolumeId(documentId) ?: return false
        if (parentVol != childVol) return false
        if (parentDocumentId.startsWith("vol:")) return true

        val parentFolderId = parseParentLocation(parentDocumentId)?.second ?: return false
        var cursorParent = when {
            documentId.startsWith("pending:") -> pendingDocs[documentId]?.parentFolderId ?: return false
            documentId.startsWith("file:") || documentId.startsWith("dir:") ->
                documentId.split(":", limit = 4).getOrNull(2)?.toLongOrNull() ?: return false
            else -> return false
        }
        var hops = 0
        while (hops < 32) {
            if (cursorParent == parentFolderId) return true
            if (cursorParent <= 0L) return false
            cursorParent = folderParents[cursorParent] ?: return false
            hops++
        }
        return false
    }

    override fun createDocument(
        parentDocumentId: String,
        mimeType: String,
        displayName: String
    ): String {
        val ctx = context ?: throw FileNotFoundException("Missing provider context")
        if (!ensureEngineReady(ctx)) throw FileNotFoundException("Engine unavailable")
        val (volumeId, parentFolderId) = parseParentLocation(parentDocumentId)
            ?: throw FileNotFoundException("Invalid parent folder: $parentDocumentId")

        val cleanName = displayName.trim().ifEmpty { "untitled_${System.currentTimeMillis()}" }
        if (mimeType == Document.MIME_TYPE_DIR) {
            val res = AetherEngineJson.parseResult<EngineFolder>(
                AetherNativeBridge.nativeCreateFolder(volumeId, parentFolderId, cleanName)
            )
            val created = res.getOrElse {
                throw FileNotFoundException(it.message ?: "Failed to create folder")
            }
            folderParents[created.id] = parentFolderId
            notifyChildrenChanged(ctx, parentDocumentId)
            return dirDocId(volumeId, parentFolderId, created.id)
        }

        val resolvedMime = if (mimeType.isBlank() || mimeType == "*/*") {
            guessMime(cleanName)
        } else {
            mimeType
        }
        val uid = UUID.randomUUID().toString()
        val safeName = File(cleanName).name.ifBlank { "file_$uid" }
        val docId = "pending:$uid"
        pendingDocs[docId] = PendingSafDocument(
            docId = docId,
            volumeId = volumeId,
            parentFolderId = parentFolderId,
            parentDocumentId = parentDocumentId,
            displayName = safeName,
            mimeType = resolvedMime
        )
        notifyChildrenChanged(ctx, parentDocumentId)
        return docId
    }

    override fun deleteDocument(documentId: String) {
        val ctx = context ?: throw FileNotFoundException("Missing provider context")
        if (!ensureEngineReady(ctx)) throw FileNotFoundException("Engine unavailable")

        pendingDocs.remove(documentId)?.let { pending ->
            val h = pending.activeHandle.getAndSet(-1L)
            if (h > 0L) {
                runCatching { AetherNativeBridge.nativeAbortSafWriteStream(h) }
            }
            notifyChildrenChanged(ctx, pending.parentDocumentId)
            return
        }

        val parts = documentId.split(":", limit = 4)
        if (parts.size != 4) throw FileNotFoundException("Cannot delete $documentId")
        val volumeId = parts[1]
        val parentId = parts[2].toLongOrNull() ?: -1L
        val targetId = parts[3].toLongOrNull()
            ?: throw FileNotFoundException("Invalid target id: $documentId")

        when (parts[0]) {
            "file" -> {
                val res = AetherEngineJson.parseResult<Int>(
                    AetherNativeBridge.nativeDeleteFile(targetId)
                )
                if (res.isFailure) {
                    throw FileNotFoundException(res.exceptionOrNull()?.message ?: "Delete file failed")
                }
            }
            "dir" -> {
                val res = AetherEngineJson.parseResult<Boolean>(
                    AetherNativeBridge.nativeDeleteFolder(targetId)
                )
                if (res.isFailure) {
                    throw FileNotFoundException(res.exceptionOrNull()?.message ?: "Delete folder failed")
                }
                folderParents.remove(targetId)
            }
            else -> throw FileNotFoundException("Unsupported documentId: $documentId")
        }
        val parentDocId = if (parentId <= 0L) rootDocId(volumeId) else {
            val grandParent = folderParents[parentId] ?: -1L
            dirDocId(volumeId, grandParent, parentId)
        }
        notifyChildrenChanged(ctx, parentDocId)
        notifyChildrenChanged(ctx, rootDocId(volumeId))
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        signal: CancellationSignal?
    ): ParcelFileDescriptor {
        val ctx = context ?: throw FileNotFoundException("Missing provider context")
        if (!ensureEngineReady(ctx)) throw FileNotFoundException("Engine unavailable")

        val isWrite = mode.contains("w")
        if (!isWrite) {
            if (!documentId.startsWith("file:")) {
                throw FileNotFoundException("Cannot read non-file document: $documentId")
            }
            val fileId = documentId.split(":", limit = 4).getOrNull(3)?.toLongOrNull()
                ?: throw FileNotFoundException("Invalid file docId: $documentId")

            val stream = AetherEngineJson.parseResult<SafStreamHandle>(
                AetherNativeBridge.nativeOpenSafReadStream(fileId)
            ).getOrElse {
                throw FileNotFoundException(it.message ?: "Failed to open encrypted stream")
            }

            val storageManager = ctx.getSystemService(Context.STORAGE_SERVICE) as StorageManager
            return storageManager.openProxyFileDescriptor(
                ParcelFileDescriptor.MODE_READ_ONLY,
                object : ProxyFileDescriptorCallback() {
                    override fun onGetSize(): Long = stream.sizeBytes

                    override fun onRead(offset: Long, size: Int, data: ByteArray): Int {
                        if (size <= 0 || offset >= stream.sizeBytes) return 0
                        val toRead = minOf(size.toLong(), stream.sizeBytes - offset).toInt()
                        val bytes = AetherNativeBridge.nativeReadSafStreamRange(
                            stream.handle,
                            offset,
                            toRead
                        ) ?: throw ErrnoException("onRead", OsConstants.EIO)
                        System.arraycopy(bytes, 0, data, 0, bytes.size)
                        return bytes.size
                    }

                    override fun onRelease() {
                        runCatching {
                            AetherNativeBridge.nativeCloseSafReadStream(stream.handle)
                        }
                    }
                },
                ioHandler
            )
        }

        // Encrypted streaming write mode (zero plaintext written to Android flash).
        val pending = pendingDocs[documentId]
        val writeSpec = if (pending != null) {
            Triple(pending.volumeId, pending.parentFolderId, pending.displayName to pending.mimeType)
        } else if (documentId.startsWith("file:")) {
            val parts = documentId.split(":", limit = 4)
            if (parts.size != 4) throw FileNotFoundException("Invalid file docId: $documentId")
            val volumeId = parts[1]
            val parentId = parts[2].toLongOrNull() ?: -1L
            val fileId = parts[3].toLongOrNull()
                ?: throw FileNotFoundException("Invalid fileId: $documentId")
            val existing = listDir(volumeId, parentId).files.firstOrNull { it.id == fileId }
                ?: throw FileNotFoundException("File not found: $documentId")
            Triple(volumeId, parentId, File(existing.name).name to existing.mimeType)
        } else {
            throw FileNotFoundException("Unsupported write target: $documentId")
        }

        val volumeId = writeSpec.first
        val parentFolderId = writeSpec.second
        val (fileName, mimeType) = writeSpec.third
        val replaceFileId = if (pending == null && documentId.startsWith("file:")) {
            documentId.split(":", limit = 4).getOrNull(3)?.toLongOrNull() ?: -1L
        } else {
            -1L
        }
        val parentDocToNotify = pending?.parentDocumentId ?: if (parentFolderId <= 0L) {
            rootDocId(volumeId)
        } else {
            dirDocId(volumeId, folderParents[parentFolderId] ?: -1L, parentFolderId)
        }

        val writeHandle = AetherEngineJson.parseResult<SafWriteHandle>(
            AetherNativeBridge.nativeOpenSafWriteStream(
                volumeId,
                parentFolderId,
                fileName,
                mimeType,
                0L
            )
        ).getOrElse {
            throw FileNotFoundException(it.message ?: "Failed to open encrypted SAF write stream")
        }
        pending?.activeHandle?.set(writeHandle.handle)

        val storageManager = ctx.getSystemService(Context.STORAGE_SERVICE) as StorageManager
        return storageManager.openProxyFileDescriptor(
            ParcelFileDescriptor.MODE_WRITE_ONLY,
            object : ProxyFileDescriptorCallback() {
                private var totalWritten = 0L
                private var failed = false

                override fun onGetSize(): Long = totalWritten

                override fun onWrite(offset: Long, size: Int, data: ByteArray): Int {
                    if (size < 0 || offset < 0) {
                        failed = true
                        throw ErrnoException("onWrite", OsConstants.EINVAL)
                    }
                    if (size == 0) return 0
                    val res = AetherEngineJson.parseResult<Int>(
                        AetherNativeBridge.nativeWriteSafStreamChunk(
                            writeHandle.handle,
                            offset,
                            data,
                            size
                        )
                    )
                    val written = res.getOrElse {
                        failed = true
                        throw ErrnoException("onWrite", OsConstants.EIO)
                    }
                    totalWritten = maxOf(totalWritten, offset + written)
                    pending?.writtenBytes?.set(totalWritten)
                    return written
                }

                override fun onFsync() {}

                override fun onRelease() {
                    try {
                        if (!failed) {
                            val res = AetherEngineJson.parseResult<EngineFile>(
                                AetherNativeBridge.nativeFinishSafWriteStream(
                                    writeHandle.handle,
                                    replaceFileId
                                )
                            )
                            if (res.isSuccess) {
                                runCatching { AetherNativeBridge.nativeSyncWithDesktop() }
                            }
                        } else {
                            runCatching {
                                AetherNativeBridge.nativeAbortSafWriteStream(writeHandle.handle)
                            }
                        }
                    } finally {
                        if (pending != null) {
                            pending.activeHandle.set(-1L)
                            pendingDocs.remove(documentId)
                        }
                        notifyChildrenChanged(ctx, parentDocToNotify)
                    }
                }
            },
            ioHandler
        )
    }

    override fun openDocumentThumbnail(
        documentId: String,
        sizeHint: Point?,
        signal: CancellationSignal?
    ): AssetFileDescriptor {
        val ctx = context ?: throw FileNotFoundException("Missing context")
        if (!documentId.startsWith("file:") || !ensureEngineReady(ctx)) {
            throw FileNotFoundException("No thumbnail for $documentId")
        }
        val fileId = documentId.split(":", limit = 4).getOrNull(3)?.toLongOrNull()
            ?: throw FileNotFoundException("Invalid fileId")
        val bytes = AetherNativeBridge.nativeLoadThumbnail(fileId)
            ?: throw FileNotFoundException("Thumbnail unavailable")
        val pipe = ParcelFileDescriptor.createReliablePipe()
        val len = bytes.size.toLong()
        ioHandler.post {
            try {
                ParcelFileDescriptor.AutoCloseOutputStream(pipe[1]).use { out ->
                    out.write(bytes)
                    out.flush()
                }
            } catch (_: Exception) {
                runCatching { pipe[1].closeWithError("Thumbnail stream aborted") }
            } finally {
                bytes.fill(0)
            }
        }
        return AssetFileDescriptor(pipe[0], 0, len)
    }

    private fun listVolumes(): List<EngineVolume> =
        AetherEngineJson.parseWithType<List<EngineVolume>>(
            AetherNativeBridge.nativeListVolumes(),
            AetherEngineJson.listVolumesType()
        ).getOrElse { emptyList() }

    private fun listDir(volumeId: String, folderId: Long): EngineDirectory =
        AetherEngineJson.parseResult<EngineDirectory>(
            AetherNativeBridge.nativeListDirectory(volumeId, folderId)
        ).getOrElse { EngineDirectory() }

    private fun parseParentLocation(documentId: String): Pair<String, Long>? = when {
        documentId.startsWith("vol:") -> documentId.removePrefix("vol:") to -1L
        documentId.startsWith("dir:") -> {
            val parts = documentId.split(":", limit = 4)
            val volId = parts.getOrNull(1) ?: return null
            val dirId = parts.getOrNull(3)?.toLongOrNull() ?: return null
            volId to dirId
        }
        else -> null
    }

    private fun extractVolumeId(documentId: String): String? = when {
        documentId.startsWith("vol:") -> documentId.removePrefix("vol:")
        documentId.startsWith("dir:") || documentId.startsWith("file:") ->
            documentId.split(":", limit = 4).getOrNull(1)
        documentId.startsWith("pending:") -> pendingDocs[documentId]?.volumeId
        else -> null
    }

    private fun includeFolderRow(
        cursor: MatrixCursor,
        volumeId: String,
        parentId: Long,
        folder: EngineFolder
    ) {
        cursor.newRow().apply {
            add(Document.COLUMN_DOCUMENT_ID, dirDocId(volumeId, parentId, folder.id))
            add(Document.COLUMN_DISPLAY_NAME, folder.name)
            add(Document.COLUMN_MIME_TYPE, Document.MIME_TYPE_DIR)
            add(Document.COLUMN_SIZE, 0L)
            add(Document.COLUMN_LAST_MODIFIED, parseIsoMs(folder.createdAt))
            add(
                Document.COLUMN_FLAGS,
                Document.FLAG_DIR_SUPPORTS_CREATE or Document.FLAG_SUPPORTS_DELETE
            )
        }
    }

    private fun includeFileRow(
        cursor: MatrixCursor,
        volumeId: String,
        parentId: Long,
        file: EngineFile
    ) {
        var flags = Document.FLAG_SUPPORTS_DELETE or Document.FLAG_SUPPORTS_WRITE
        if (file.hasThumbnail) {
            flags = flags or Document.FLAG_SUPPORTS_THUMBNAIL
        }
        cursor.newRow().apply {
            add(Document.COLUMN_DOCUMENT_ID, fileDocId(volumeId, parentId, file.id))
            add(Document.COLUMN_DISPLAY_NAME, file.name)
            add(Document.COLUMN_MIME_TYPE, file.mimeType.ifBlank { "application/octet-stream" })
            add(Document.COLUMN_SIZE, file.sizeBytes)
            add(Document.COLUMN_LAST_MODIFIED, parseIsoMs(file.updatedAt))
            add(Document.COLUMN_FLAGS, flags)
        }
    }

    private fun includePendingRow(cursor: MatrixCursor, pending: PendingSafDocument) {
        cursor.newRow().apply {
            add(Document.COLUMN_DOCUMENT_ID, pending.docId)
            add(Document.COLUMN_DISPLAY_NAME, pending.displayName)
            add(Document.COLUMN_MIME_TYPE, pending.mimeType)
            add(
                Document.COLUMN_SIZE,
                pending.writtenBytes.get()
            )
            add(Document.COLUMN_LAST_MODIFIED, pending.createdAtMs)
            add(
                Document.COLUMN_FLAGS,
                Document.FLAG_SUPPORTS_WRITE or Document.FLAG_SUPPORTS_DELETE
            )
        }
    }

    private fun parseIsoMs(iso: String): Long =
        runCatching { Instant.parse(iso).toEpochMilli() }
            .getOrDefault(System.currentTimeMillis())

    private fun guessMime(name: String): String {
        val ext = name.substringAfterLast('.', "").lowercase()
        if (ext.isNotEmpty()) {
            MimeTypeMap.getSingleton().getMimeTypeFromExtension(ext)?.let { return it }
        }
        return "application/octet-stream"
    }

    companion object {
        const val AUTHORITY = "com.aetheros.documents"

        private val DEFAULT_ROOT_PROJECTION = arrayOf(
            Root.COLUMN_ROOT_ID,
            Root.COLUMN_MIME_TYPES,
            Root.COLUMN_FLAGS,
            Root.COLUMN_ICON,
            Root.COLUMN_TITLE,
            Root.COLUMN_SUMMARY,
            Root.COLUMN_DOCUMENT_ID
        )

        private val DEFAULT_DOCUMENT_PROJECTION = arrayOf(
            Document.COLUMN_DOCUMENT_ID,
            Document.COLUMN_MIME_TYPE,
            Document.COLUMN_DISPLAY_NAME,
            Document.COLUMN_LAST_MODIFIED,
            Document.COLUMN_FLAGS,
            Document.COLUMN_SIZE
        )

        fun rootDocId(volumeId: String): String = "vol:$volumeId"
        fun dirDocId(volumeId: String, parentId: Long, folderId: Long): String =
            "dir:$volumeId:$parentId:$folderId"
        fun fileDocId(volumeId: String, parentId: Long, fileId: Long): String =
            "file:$volumeId:$parentId:$fileId"

        fun notifyRootsChanged(context: Context) {
            runCatching {
                context.contentResolver.notifyChange(
                    DocumentsContract.buildRootsUri(AUTHORITY),
                    null
                )
            }
        }

        fun notifyChildrenChanged(context: Context, parentDocumentId: String) {
            runCatching {
                context.contentResolver.notifyChange(
                    DocumentsContract.buildChildDocumentsUri(AUTHORITY, parentDocumentId),
                    null
                )
            }
        }
    }
}
