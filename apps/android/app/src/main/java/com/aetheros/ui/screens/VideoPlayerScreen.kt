package com.aetheros.ui.screens

import android.app.Activity
import android.content.Context
import android.content.ContextWrapper
import android.content.pm.ActivityInfo
import android.net.Uri
import android.os.Build
import android.util.Log
import android.view.View
import android.view.WindowManager
import androidx.activity.compose.BackHandler
import androidx.annotation.OptIn as AndroidxOptIn
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.filled.AspectRatio
import androidx.compose.material.icons.filled.Fullscreen
import androidx.compose.material.icons.filled.FullscreenExit
import androidx.compose.material.icons.filled.MusicNote
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import androidx.media3.common.MediaItem
import androidx.media3.common.PlaybackException
import androidx.media3.common.Player
import androidx.media3.common.util.UnstableApi
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.exoplayer.DefaultLoadControl
import androidx.media3.exoplayer.ExoPlayer
import androidx.media3.exoplayer.source.DefaultMediaSourceFactory
import androidx.media3.ui.AspectRatioFrameLayout
import androidx.media3.ui.PlayerView
import androidx.navigation.NavController
import com.aetheros.data.VaultRepository
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

private tailrec fun Context.findActivity(): Activity? = when (this) {
    is Activity -> this
    is ContextWrapper -> baseContext.findActivity()
    else -> null
}

@HiltViewModel
class VideoPlayerViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    private val _streamUrl = MutableStateFlow<String?>(null)
    val streamUrl: StateFlow<String?> = _streamUrl

    private val _isLoading = MutableStateFlow(true)
    val isLoading: StateFlow<Boolean> = _isLoading

    private val _error = MutableStateFlow<String?>(null)
    val error: StateFlow<String?> = _error

    fun prepareStream(fileId: Long) {
        viewModelScope.launch {
            _isLoading.value = true
            _error.value = null
            _streamUrl.value = null
            val res = vaultRepo.openMediaStream(fileId)
            _isLoading.value = false
            res.onSuccess { stream ->
                _streamUrl.value = stream.url
            }.onFailure { err ->
                Log.e("AetherVideo", "prepareStream(fileId=$fileId) failed: ${err.message}", err)
                _error.value = err.message ?: "Failed to open encrypted media stream"
            }
        }
    }

    fun closeStream() {
        viewModelScope.launch {
            vaultRepo.closeMediaStream()
        }
    }
}

@AndroidxOptIn(UnstableApi::class)
private fun createVideoExoPlayer(
    context: Context,
    url: String,
    onPlaybackError: (String) -> Unit
): ExoPlayer {
    val httpDataSourceFactory = DefaultHttpDataSource.Factory()
        .setConnectTimeoutMs(30_000)
        .setReadTimeoutMs(120_000)
        .setAllowCrossProtocolRedirects(true)

    val loadControl = DefaultLoadControl.Builder()
        .setBufferDurationsMs(15_000, 45_000, 400, 1_500)
        .build()

    return ExoPlayer.Builder(context)
        .setMediaSourceFactory(DefaultMediaSourceFactory(httpDataSourceFactory))
        .setLoadControl(loadControl)
        .build()
        .apply {
            addListener(object : Player.Listener {
                override fun onPlayerError(error: PlaybackException) {
                    Log.e("AetherVideo", "ExoPlayer error: ${error.errorCodeName}", error)
                    val causeDetail = error.cause?.localizedMessage?.let { ": $it" } ?: ""
                    onPlaybackError("${error.errorCodeName}$causeDetail")
                }
            })
            setMediaItem(MediaItem.fromUri(Uri.parse(url)))
            prepare()
            playWhenReady = true
        }
}

@AndroidxOptIn(UnstableApi::class)
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun VideoPlayerScreen(
    fileId: Long,
    fileName: String,
    navController: NavController,
    viewModel: VideoPlayerViewModel = hiltViewModel()
) {
    val context = LocalContext.current
    val view = LocalView.current
    val activity = remember(context) { context.findActivity() }
    val isLoading by viewModel.isLoading.collectAsState()
    val error by viewModel.error.collectAsState()
    val streamUrl by viewModel.streamUrl.collectAsState()

    var exoPlayer by remember { mutableStateOf<ExoPlayer?>(null) }
    var playerError by remember { mutableStateOf<String?>(null) }
    var retryCounter by remember { mutableStateOf(0) }
    var isFullscreen by rememberSaveable { mutableStateOf(false) }
    var fillScreen by rememberSaveable { mutableStateOf(false) }
    var controllerVisible by remember { mutableStateOf(true) }

    val isAudio = remember(fileName) {
        val lower = fileName.lowercase()
        listOf(".mp3", ".wav", ".flac", ".ogg", ".aac", ".m4a", ".opus").any { lower.endsWith(it) }
    }

    BackHandler(enabled = isFullscreen && !isAudio) {
        isFullscreen = false
    }

    LaunchedEffect(isFullscreen, isAudio) {
        val window = activity?.window ?: return@LaunchedEffect
        val insetsController = WindowInsetsControllerCompat(window, view)
        if (isFullscreen && !isAudio) {
            insetsController.systemBarsBehavior =
                WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
            insetsController.hide(WindowInsetsCompat.Type.systemBars())
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
                window.attributes = window.attributes.apply {
                    layoutInDisplayCutoutMode =
                        WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
                }
            }
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        } else {
            insetsController.show(WindowInsetsCompat.Type.systemBars())
            activity.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
        }
    }

    LaunchedEffect(fileId, retryCounter) {
        exoPlayer?.release()
        exoPlayer = null
        playerError = null
        viewModel.prepareStream(fileId)
    }

    LaunchedEffect(streamUrl) {
        val url = streamUrl ?: return@LaunchedEffect
        if (exoPlayer == null) {
            exoPlayer = createVideoExoPlayer(context, url) { message ->
                playerError = message
                exoPlayer?.release()
                exoPlayer = null
            }
        }
    }

    DisposableEffect(Unit) {
        activity?.window?.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        onDispose {
            activity?.window?.let { w ->
                WindowInsetsControllerCompat(w, view).show(WindowInsetsCompat.Type.systemBars())
                w.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            }
            activity?.requestedOrientation = ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            exoPlayer?.release()
            viewModel.closeStream()
        }
    }

    Scaffold(
        topBar = {
            if (!isFullscreen || isAudio) {
                TopAppBar(
                    title = {
                        Text(
                            text = fileName,
                            style = MaterialTheme.typography.titleMedium,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    },
                    navigationIcon = {
                        IconButton(onClick = { navController.navigateUp() }) {
                            Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back")
                        }
                    },
                    actions = {
                        if (!isAudio) {
                            IconButton(onClick = { isFullscreen = true }) {
                                Icon(
                                    imageVector = Icons.Default.Fullscreen,
                                    contentDescription = "Fullscreen"
                                )
                            }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(
                        containerColor = Color.Black,
                        titleContentColor = Color.White,
                        navigationIconContentColor = Color.White,
                        actionIconContentColor = Color.White
                    )
                )
            }
        },
        containerColor = Color.Black
    ) { padding ->
        val displayError = error ?: playerError
        Box(
            modifier = Modifier
                .fillMaxSize()
                .then(if (isFullscreen && !isAudio) Modifier else Modifier.padding(padding))
                .background(Color.Black)
        ) {
            if (isLoading) {
                Column(
                    modifier = Modifier.align(Alignment.Center),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    CircularProgressIndicator(color = Color.White)
                    Spacer(modifier = Modifier.height(12.dp))
                    Text(
                        text = "Decrypting and buffering media...",
                        color = Color.White,
                        style = MaterialTheme.typography.bodyMedium
                    )
                }
            } else if (displayError != null) {
                Column(
                    modifier = Modifier
                        .align(Alignment.Center)
                        .padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    Text(
                        text = "Failed to load media: $displayError",
                        color = MaterialTheme.colorScheme.error,
                        textAlign = TextAlign.Center
                    )
                    Spacer(modifier = Modifier.height(16.dp))
                    Button(onClick = { retryCounter++ }) {
                        Text("Retry")
                    }
                }
            } else {
                exoPlayer?.let { player ->
                    Box(modifier = Modifier.fillMaxSize()) {
                        AndroidView(
                            factory = { ctx ->
                                PlayerView(ctx).apply {
                                    this.player = player
                                    useController = true
                                    keepScreenOn = true
                                    setShowBuffering(PlayerView.SHOW_BUFFERING_WHEN_PLAYING)
                                    resizeMode = if (fillScreen) {
                                        AspectRatioFrameLayout.RESIZE_MODE_ZOOM
                                    } else {
                                        AspectRatioFrameLayout.RESIZE_MODE_FIT
                                    }
                                    if (!isAudio) {
                                        setFullscreenButtonClickListener { _ ->
                                            isFullscreen = !isFullscreen
                                        }
                                    }
                                    setControllerVisibilityListener(
                                        PlayerView.ControllerVisibilityListener { visibility ->
                                            controllerVisible = visibility == View.VISIBLE
                                        }
                                    )
                                }
                            },
                            update = { playerView ->
                                if (playerView.player !== player) {
                                    playerView.player = player
                                }
                                val targetResize = if (fillScreen) {
                                    AspectRatioFrameLayout.RESIZE_MODE_ZOOM
                                } else {
                                    AspectRatioFrameLayout.RESIZE_MODE_FIT
                                }
                                if (playerView.resizeMode != targetResize) {
                                    playerView.resizeMode = targetResize
                                }
                            },
                            modifier = Modifier.fillMaxSize()
                        )
                        if (isFullscreen && !isAudio && controllerVisible) {
                            Row(
                                modifier = Modifier
                                    .align(Alignment.TopCenter)
                                    .fillMaxWidth()
                                    .background(Color.Black.copy(alpha = 0.55f))
                                    .padding(horizontal = 12.dp, vertical = 8.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                IconButton(onClick = { isFullscreen = false }) {
                                    Icon(
                                        imageVector = Icons.AutoMirrored.Filled.ArrowBack,
                                        contentDescription = "Exit fullscreen",
                                        tint = Color.White
                                    )
                                }
                                Text(
                                    text = fileName,
                                    style = MaterialTheme.typography.titleMedium,
                                    color = Color.White,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                    modifier = Modifier.weight(1f).padding(horizontal = 8.dp)
                                )
                                IconButton(onClick = { fillScreen = !fillScreen }) {
                                    Icon(
                                        imageVector = Icons.Default.AspectRatio,
                                        contentDescription = if (fillScreen) "Fit screen" else "Fill screen",
                                        tint = if (fillScreen) Color(0xFF4ADE80) else Color.White
                                    )
                                }
                                IconButton(onClick = { isFullscreen = false }) {
                                    Icon(
                                        imageVector = Icons.Default.FullscreenExit,
                                        contentDescription = "Exit fullscreen",
                                        tint = Color.White
                                    )
                                }
                            }
                        }
                        if (isAudio) {
                            Column(
                                modifier = Modifier
                                    .align(Alignment.Center)
                                    .padding(bottom = 84.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(12.dp)
                            ) {
                                Surface(
                                    modifier = Modifier.size(116.dp),
                                    shape = androidx.compose.foundation.shape.CircleShape,
                                    color = Color(0xFF14532D).copy(alpha = 0.65f)
                                ) {
                                    Box(contentAlignment = Alignment.Center) {
                                        Icon(
                                            imageVector = Icons.Default.MusicNote,
                                            contentDescription = null,
                                            tint = Color(0xFF4ADE80),
                                            modifier = Modifier.size(56.dp)
                                        )
                                    }
                                }
                                Text(
                                    text = fileName,
                                    style = MaterialTheme.typography.titleMedium,
                                    color = Color.White,
                                    textAlign = TextAlign.Center,
                                    modifier = Modifier.padding(horizontal = 24.dp)
                                )
                                Text(
                                    text = "Decrypted zero-disk audio stream",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = Color.LightGray
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
