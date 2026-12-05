package com.aetheros.ui.screens

import android.graphics.BitmapFactory
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.detectTransformGestures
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
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.navigation.NavController
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.EngineFile
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.net.HttpURLConnection
import java.net.URL
import javax.inject.Inject

@HiltViewModel
class ImageGalleryViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    private val _images = MutableStateFlow<List<EngineFile>>(emptyList())
    val images: StateFlow<List<EngineFile>> = _images

    private val _loadedBitmaps = MutableStateFlow<Map<Long, ImageBitmap>>(emptyMap())
    val loadedBitmaps: StateFlow<Map<Long, ImageBitmap>> = _loadedBitmaps

    private val _loadingIds = MutableStateFlow<Set<Long>>(emptySet())
    val loadingIds: StateFlow<Set<Long>> = _loadingIds

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    private val _pinBusy = MutableStateFlow(false)
    val pinBusy: StateFlow<Boolean> = _pinBusy

    fun loadGallery(volumeId: String, initialFileId: Long, folderId: Long?) {
        viewModelScope.launch {
            _error.value = null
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
        }
    }

    fun ensureDecoded(fileId: Long) {
        if (_loadedBitmaps.value.containsKey(fileId) || _loadingIds.value.contains(fileId)) return
        viewModelScope.launch {
            _loadingIds.value = _loadingIds.value + fileId
            try {
                val streamRes = vaultRepo.openMediaStream(fileId)
                val stream = streamRes.getOrElse {
                    _error.value = it.message ?: "Failed to decrypt image"
                    return@launch
                }
                val bmp = withContext(Dispatchers.IO) {
                    val conn = (URL(stream.url).openConnection() as HttpURLConnection).apply {
                        connectTimeout = 20_000
                        readTimeout = 60_000
                    }
                    try {
                        conn.inputStream.use { input ->
                            BitmapFactory.decodeStream(input)?.asImageBitmap()
                        }
                    } finally {
                        conn.disconnect()
                    }
                }
                vaultRepo.closeMediaStream()
                if (bmp != null) {
                    _loadedBitmaps.value = _loadedBitmaps.value + (fileId to bmp)
                } else {
                    _error.value = "Unsupported or damaged image format"
                }
            } finally {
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
    val bitmaps by viewModel.loadedBitmaps.collectAsState()
    val loadingIds by viewModel.loadingIds.collectAsState()
    val error by viewModel.error.collectAsState()
    val pinBusy by viewModel.pinBusy.collectAsState()

    LaunchedEffect(volumeId, initialFileId, folderId) {
        viewModel.loadGallery(volumeId, initialFileId, folderId)
    }

    val startIdx = remember(images, initialFileId) {
        images.indexOfFirst { it.id == initialFileId }.coerceAtLeast(0)
    }
    val pagerState = rememberPagerState(initialPage = startIdx) { images.size.coerceAtLeast(1) }

    LaunchedEffect(images, pagerState.currentPage) {
        images.getOrNull(pagerState.currentPage)?.let { current ->
            viewModel.ensureDecoded(current.id)
        }
    }

    val currentFile = images.getOrNull(pagerState.currentPage)

    Scaffold(
        containerColor = Color.Black,
        topBar = {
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
                    containerColor = Color.Black.copy(alpha = 0.85f),
                    titleContentColor = Color.White,
                    navigationIconContentColor = Color.White
                )
            )
        }
    ) { padding ->
        Box(
            modifier = Modifier
                .fillMaxSize()
                .padding(padding)
                .background(Color.Black)
        ) {
            if (images.isEmpty()) {
                CircularProgressIndicator(
                    modifier = Modifier.align(Alignment.Center),
                    color = Color.White
                )
            } else {
                HorizontalPager(
                    state = pagerState,
                    modifier = Modifier.fillMaxSize()
                ) { page ->
                    val file = images[page]
                    val bmp = bitmaps[file.id]
                    val loading = loadingIds.contains(file.id)

                    var scale by remember(file.id) { mutableFloatStateOf(1f) }
                    var offsetX by remember(file.id) { mutableFloatStateOf(0f) }
                    var offsetY by remember(file.id) { mutableFloatStateOf(0f) }

                    Box(
                        modifier = Modifier
                            .fillMaxSize()
                            .pointerInput(file.id) {
                                detectTapGestures(
                                    onDoubleTap = {
                                        if (scale > 1.2f) {
                                            scale = 1f
                                            offsetX = 0f
                                            offsetY = 0f
                                        } else {
                                            scale = 2.5f
                                        }
                                    }
                                )
                            }
                            .pointerInput(file.id) {
                                detectTransformGestures { _, pan, zoom, _ ->
                                    val newScale = (scale * zoom).coerceIn(1f, 5f)
                                    scale = newScale
                                    if (newScale > 1.05f) {
                                        offsetX += pan.x
                                        offsetY += pan.y
                                    } else {
                                        offsetX = 0f
                                        offsetY = 0f
                                    }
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
                            loading -> {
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
                                    Text(
                                        text = error ?: "Tap retry or check network/vault lock",
                                        color = Color.White,
                                        modifier = Modifier.padding(16.dp),
                                        fontWeight = FontWeight.Medium
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
