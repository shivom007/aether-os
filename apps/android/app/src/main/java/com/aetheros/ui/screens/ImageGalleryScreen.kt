package com.aetheros.ui.screens

import android.graphics.BitmapFactory
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.pager.HorizontalPager
import androidx.compose.foundation.pager.rememberPagerState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.CloudDone
import androidx.compose.material.icons.filled.CloudDownload
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.input.pointer.positionChanged
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.navigation.NavController
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.EngineFile
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlinx.coroutines.withContext
import java.net.HttpURLConnection
import java.net.URL
import javax.inject.Inject

internal fun calculateImageSampleSize(width: Int, height: Int, maxDim: Int = 2560): Int {
    if (width <= 0 || height <= 0 || maxDim <= 0) return 1
    var sample = 1
    while ((width / sample) > maxDim || (height / sample) > maxDim) {
        sample *= 2
    }
    return sample
}

@HiltViewModel
class ImageGalleryViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    private val decodeMutex = Mutex()
    private var prefetchJob: Job? = null

    private val _images = MutableStateFlow<List<EngineFile>>(emptyList())
    val images: StateFlow<List<EngineFile>> = _images

    private val _isLoadingGallery = MutableStateFlow(true)
    val isLoadingGallery: StateFlow<Boolean> = _isLoadingGallery

    private val _loadedBitmaps = MutableStateFlow<Map<Long, ImageBitmap>>(emptyMap())
    val loadedBitmaps: StateFlow<Map<Long, ImageBitmap>> = _loadedBitmaps

    private val _loadingIds = MutableStateFlow<Set<Long>>(emptySet())
    val loadingIds: StateFlow<Set<Long>> = _loadingIds

    private val _failedErrors = MutableStateFlow<Map<Long, String>>(emptyMap())
    val failedErrors: StateFlow<Map<Long, String>> = _failedErrors

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    private val _pinBusy = MutableStateFlow(false)
    val pinBusy: StateFlow<Boolean> = _pinBusy

    fun loadGallery(volumeId: String, initialFileId: Long, folderId: Long?) {
        prefetchJob?.cancel()
        viewModelScope.launch {
            _isLoadingGallery.value = true
            _error.value = null
            _images.value = emptyList()
            _failedErrors.value = emptyMap()
            try {
                val res = vaultRepo.listDirectory(volumeId, folderId)
                res.onSuccess { dir ->
                    val imgs = dir.files.filter { isImageEngineFile(it) }
                    _images.value = if (imgs.any { it.id == initialFileId }) {
                        imgs
                    } else {
                        imgs + EngineFile(
                            id = initialFileId,
                            volumeId = volumeId,
                            name = "Image",
                            mimeType = "image/*"
                        )
                    }
                }.onFailure { err ->
                    _error.value = err.message ?: "Could not load images"
                }
            } finally {
                _isLoadingGallery.value = false
            }
        }
    }

    fun prefetchNeighbors(images: List<EngineFile>, currentPage: Int) {
        val targets = listOfNotNull(
            images.getOrNull(currentPage)?.id,
            images.getOrNull(currentPage + 1)?.id,
            images.getOrNull(currentPage - 1)?.id
        ).distinct()
        prefetchJob?.cancel()
        prefetchJob = viewModelScope.launch {
            for (id in targets) {
                decodeAndCache(id, forceRetry = false)
            }
        }
    }

    fun ensureDecoded(fileId: Long, forceRetry: Boolean = false) {
        viewModelScope.launch {
            decodeAndCache(fileId, forceRetry)
        }
    }

    private suspend fun decodeAndCache(fileId: Long, forceRetry: Boolean) {
        decodeMutex.withLock {
            if (!forceRetry && _loadedBitmaps.value.containsKey(fileId)) {
                return
            }
            _failedErrors.value = _failedErrors.value - fileId
            _loadingIds.value = _loadingIds.value + fileId
            try {
                val streamRes = vaultRepo.openMediaStream(fileId)
                val stream = streamRes.getOrElse {
                    _failedErrors.value = _failedErrors.value + (
                        fileId to (it.message ?: "Failed to decrypt image")
                    )
                    return
                }
                val bmp = withContext(Dispatchers.IO) {
                    val conn = (URL(stream.url).openConnection() as HttpURLConnection).apply {
                        connectTimeout = 20_000
                        readTimeout = 60_000
                    }
                    try {
                        val code = conn.responseCode
                        if (code >= 400) {
                            throw IllegalStateException("Media stream HTTP $code")
                        }
                        val bytes = conn.inputStream.use { it.readBytes() }
                        val bounds = BitmapFactory.Options().apply {
                            inJustDecodeBounds = true
                        }
                        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
                        val sampleSize = calculateImageSampleSize(bounds.outWidth, bounds.outHeight)
                        val decodeOpts = BitmapFactory.Options().apply {
                            inSampleSize = sampleSize
                        }
                        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, decodeOpts)?.asImageBitmap()
                    } finally {
                        conn.disconnect()
                    }
                }
                if (bmp != null) {
                    val updated = LinkedHashMap(_loadedBitmaps.value)
                    updated[fileId] = bmp
                    if (updated.size > MAX_CACHED_IMAGES) {
                        val evictKeys = updated.keys.filter { it != fileId }.take(updated.size - MAX_CACHED_IMAGES)
                        evictKeys.forEach { updated.remove(it) }
                    }
                    _loadedBitmaps.value = updated
                } else {
                    _failedErrors.value = _failedErrors.value + (
                        fileId to "Unsupported or damaged image format"
                    )
                }
            } catch (ce: CancellationException) {
                throw ce
            } catch (e: Exception) {
                _failedErrors.value = _failedErrors.value + (
                    fileId to (e.message ?: "Failed to decode image")
                )
            } finally {
                runCatching { vaultRepo.closeMediaStream() }
                _loadingIds.value = _loadingIds.value - fileId
            }
        }
    }

    fun togglePin(file: EngineFile) {
        viewModelScope.launch {
            _pinBusy.value = true
            val res = vaultRepo.setFilePinned(file.id, !file.isPinned)
            _pinBusy.value = false
            res.onSuccess { nowPinned ->
                _images.value = _images.value.map {
                    if (it.id == file.id) it.copy(isPinned = nowPinned) else it
                }
            }
        }
    }

    override fun onCleared() {
        prefetchJob?.cancel()
        viewModelScope.launch {
            vaultRepo.closeMediaStream()
        }
        super.onCleared()
    }

    private fun isImageEngineFile(f: EngineFile): Boolean {
        if (f.mimeType.startsWith("image/")) return true
        val lower = f.name.lowercase()
        return listOf(".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp").any { lower.endsWith(it) }
    }

    private companion object {
        const val MAX_CACHED_IMAGES = 12
    }
}

@OptIn(ExperimentalFoundationApi::class, ExperimentalMaterial3Api::class)
@Composable
fun ImageGalleryScreen(
    volumeId: String,
    initialFileId: Long,
    folderId: Long?,
    navController: NavController,
    viewModel: ImageGalleryViewModel = hiltViewModel()
) {
    val images by viewModel.images.collectAsState()
    val isLoadingGallery by viewModel.isLoadingGallery.collectAsState()
    val bitmaps by viewModel.loadedBitmaps.collectAsState()
    val loadingIds by viewModel.loadingIds.collectAsState()
    val failedErrors by viewModel.failedErrors.collectAsState()
    val error by viewModel.error.collectAsState()
    val pinBusy by viewModel.pinBusy.collectAsState()

    var showControls by remember { mutableStateOf(true) }

    LaunchedEffect(volumeId, initialFileId, folderId) {
        viewModel.loadGallery(volumeId, initialFileId, folderId)
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black)
    ) {
        if (isLoadingGallery || images.isEmpty()) {
            TopAppBar(
                title = { Text("Encrypted Image", maxLines = 1, overflow = TextOverflow.Ellipsis) },
                navigationIcon = {
                    IconButton(onClick = { navController.navigateUp() }) {
                        Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                    }
                },
                colors = TopAppBarDefaults.topAppBarColors(
                    containerColor = Color.Black.copy(alpha = 0.85f),
                    titleContentColor = Color.White,
                    navigationIconContentColor = Color.White
                )
            )
            if (isLoadingGallery) {
                CircularProgressIndicator(
                    modifier = Modifier.align(Alignment.Center),
                    color = Color.White
                )
            } else {
                Text(
                    text = error ?: "No images found",
                    color = Color.White,
                    modifier = Modifier.align(Alignment.Center).padding(24.dp)
                )
            }
        } else {
            key(volumeId, initialFileId, folderId) {
                val startIdx = remember(volumeId, initialFileId, folderId) {
                    images.indexOfFirst { it.id == initialFileId }.coerceAtLeast(0)
                }
                val pagerState = rememberPagerState(initialPage = startIdx) { images.size }
                var isCurrentPageZoomed by remember { mutableStateOf(false) }

                LaunchedEffect(images, pagerState.currentPage) {
                    isCurrentPageZoomed = false
                    viewModel.prefetchNeighbors(images, pagerState.currentPage)
                }

                HorizontalPager(
                    state = pagerState,
                    beyondViewportPageCount = 1,
                    userScrollEnabled = !isCurrentPageZoomed,
                    modifier = Modifier.fillMaxSize()
                ) { page ->
                    val file = images[page]
                    val bmp = bitmaps[file.id]
                    val loading = loadingIds.contains(file.id)
                    val pageError = failedErrors[file.id]

                    var scale by remember(file.id) { mutableFloatStateOf(1f) }
                    var offsetX by remember(file.id) { mutableFloatStateOf(0f) }
                    var offsetY by remember(file.id) { mutableFloatStateOf(0f) }
                    var containerSize by remember { mutableStateOf(IntSize.Zero) }

                    LaunchedEffect(pagerState.currentPage) {
                        if (pagerState.currentPage != page && scale != 1f) {
                            scale = 1f
                            offsetX = 0f
                            offsetY = 0f
                        }
                        if (pagerState.currentPage == page) {
                            isCurrentPageZoomed = scale > 1.02f
                        }
                    }

                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .onSizeChanged { containerSize = it }
                            .pointerInput(file.id) {
                                detectTapGestures(
                                    onTap = { showControls = !showControls },
                                    onDoubleTap = {
                                        if (scale > 1.2f) {
                                            scale = 1f
                                            offsetX = 0f
                                            offsetY = 0f
                                            isCurrentPageZoomed = false
                                        } else {
                                            scale = 2.5f
                                            isCurrentPageZoomed = true
                                        }
                                    }
                                )
                            }
                            .pointerInput(file.id) {
                                awaitEachGesture {
                                    awaitFirstDown(requireUnconsumed = false)
                                    do {
                                        val event = awaitPointerEvent()
                                        val pressedCount = event.changes.count { it.pressed }
                                        val zoomChange = event.calculateZoom()
                                        val panChange = event.calculatePan()
                                        if (pressedCount > 1 || zoomChange != 1f || scale > 1.02f) {
                                            val newScale = (scale * zoomChange).coerceIn(1f, 5f)
                                            scale = newScale
                                            isCurrentPageZoomed = newScale > 1.02f
                                            if (newScale > 1.02f) {
                                                val maxX = ((containerSize.width * (newScale - 1f)) / 2f).coerceAtLeast(0f)
                                                val maxY = ((containerSize.height * (newScale - 1f)) / 2f).coerceAtLeast(0f)
                                                offsetX = (offsetX + panChange.x).coerceIn(-maxX, maxX)
                                                offsetY = (offsetY + panChange.y).coerceIn(-maxY, maxY)
                                            } else {
                                                offsetX = 0f
                                                offsetY = 0f
                                            }
                                            event.changes.forEach { change ->
                                                if (change.positionChanged()) {
                                                    change.consume()
                                                }
                                            }
                                        }
                                    } while (event.changes.any { it.pressed })
                                }
                            },
                        contentAlignment = Alignment.Center
                    ) {
                        when {
                            bmp != null -> {
                                Image(
                                    bitmap = bmp,
                                    contentDescription = file.name,
                                    contentScale = ContentScale.Fit,
                                    modifier = Modifier
                                        .fillMaxSize()
                                        .graphicsLayer(
                                            scaleX = scale,
                                            scaleY = scale,
                                            translationX = offsetX,
                                            translationY = offsetY
                                        )
                                )
                            }
                            loading || pageError == null -> {
                                Column(horizontalAlignment = Alignment.CenterHorizontally) {
                                    CircularProgressIndicator(color = Color.White)
                                    Spacer(modifier = Modifier.height(10.dp))
                                    Text(
                                        "Decrypting image...",
                                        color = Color.White,
                                        style = MaterialTheme.typography.bodyMedium
                                    )
                                }
                            }
                            else -> {
                                Surface(
                                    shape = RoundedCornerShape(12.dp),
                                    color = Color(0xFF1E293B),
                                    modifier = Modifier.padding(24.dp)
                                ) {
                                    Column(
                                        modifier = Modifier.padding(18.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                        verticalArrangement = Arrangement.spacedBy(12.dp)
                                    ) {
                                        Text(
                                            text = pageError,
                                            color = Color.White,
                                            fontWeight = FontWeight.Medium
                                        )
                                        Button(onClick = { viewModel.ensureDecoded(file.id, forceRetry = true) }) {
                                            Text("Retry")
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                val currentFile = images.getOrNull(pagerState.currentPage)
                AnimatedVisibility(
                    visible = showControls,
                    enter = fadeIn(),
                    exit = fadeOut(),
                    modifier = Modifier.align(Alignment.TopCenter)
                ) {
                    TopAppBar(
                        title = {
                            Column {
                                Text(
                                    text = currentFile?.name ?: "Encrypted Image",
                                    style = MaterialTheme.typography.titleMedium,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                                if (images.size > 1) {
                                    Text(
                                        text = "${pagerState.currentPage + 1} of ${images.size}",
                                        style = MaterialTheme.typography.bodySmall,
                                        color = Color.LightGray
                                    )
                                }
                            }
                        },
                        navigationIcon = {
                            IconButton(onClick = { navController.navigateUp() }) {
                                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                            }
                        },
                        actions = {
                            currentFile?.let { file ->
                                IconButton(
                                    onClick = { viewModel.togglePin(file) },
                                    enabled = !pinBusy
                                ) {
                                    Icon(
                                        imageVector = if (file.isPinned) Icons.Default.CloudDone else Icons.Default.CloudDownload,
                                        contentDescription = if (file.isPinned) "Pinned offline" else "Pin offline",
                                        tint = if (file.isPinned) Color(0xFF4ADE80) else Color.White
                                    )
                                }
                            }
                        },
                        colors = TopAppBarDefaults.topAppBarColors(
                            containerColor = Color.Black.copy(alpha = 0.72f),
                            titleContentColor = Color.White,
                            navigationIconContentColor = Color.White
                        )
                    )
                }
            }
        }
    }
}
