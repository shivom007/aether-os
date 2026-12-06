package com.aetheros.ui.screens

import android.Manifest
import android.content.pm.PackageManager
import android.net.Uri
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.ArrowBack
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.automirrored.filled.ViewList
import androidx.compose.material.icons.filled.Close
import androidx.compose.material.icons.filled.CloudDone
import androidx.compose.material.icons.filled.CloudDownload
import androidx.compose.material.icons.filled.CreateNewFolder
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.GridView
import androidx.compose.material.icons.filled.Image
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.PhotoCamera
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material.icons.filled.Videocam
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.navigation.NavController
import com.aetheros.nativebridge.BiometricAuthHelper
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.ConfirmDeleteDialog
import com.aetheros.ui.components.PassphrasePrompt
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.theme.LocalAetherPalette

@Composable
fun FileBrowserScreen(
    volumeId: String,
    navController: NavController,
    viewModel: FileBrowserViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current

    val vaultName by viewModel.vaultName.collectAsState()
    val vaultKind by viewModel.vaultKind.collectAsState()
    val isUnlocked by viewModel.isUnlocked.collectAsState()
    val items by viewModel.items.collectAsState()
    val thumbnails by viewModel.thumbnails.collectAsState()
    val isLoading by viewModel.isLoading.collectAsState()
    val error by viewModel.error.collectAsState()
    val banner by viewModel.statusBanner.collectAsState()
    val path by viewModel.path.collectAsState()
    val previewImage by viewModel.previewImage.collectAsState()

    var searchQuery by remember { mutableStateOf("") }
    var gridView by remember { mutableStateOf(false) }
    var showUnlockDialog by remember { mutableStateOf(false) }
    var showNewFolderDialog by remember { mutableStateOf(false) }
    var pendingExportFile by remember { mutableStateOf<AetherItem.File?>(null) }
    var pendingDeleteItem by remember { mutableStateOf<AetherItem?>(null) }
    var pendingCapture by remember { mutableStateOf<Triple<java.io.File, Uri, String>?>(null) }
    var pendingCameraMode by remember { mutableStateOf<String?>(null) }

    LaunchedEffect(volumeId) {
        viewModel.refreshLockState()
    }

    BackHandler(enabled = path.size > 1) {
        viewModel.navigateUp()
    }

    val takePictureLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.TakePicture()
    ) { saved ->
        val cap = pendingCapture
        pendingCapture = null
        if (cap != null) {
            if (saved && cap.first.exists() && cap.first.length() > 0L) {
                viewModel.uploadCapturedFile(cap.first, cap.third)
            } else {
                cap.first.delete()
            }
        }
    }

    val captureVideoLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.CaptureVideo()
    ) { saved ->
        val cap = pendingCapture
        pendingCapture = null
        if (cap != null) {
            if (saved && cap.first.exists() && cap.first.length() > 0L) {
                viewModel.uploadCapturedFile(cap.first, cap.third)
            } else {
                cap.first.delete()
            }
        }
    }

    fun startCameraCapture(mode: String) {
        val dir = java.io.File(context.cacheDir, "capture_staging").apply { mkdirs() }
        val ts = System.currentTimeMillis()
        val (file, mime) = if (mode == "video") {
            java.io.File(dir, "VID_$ts.mp4") to "video/mp4"
        } else {
            java.io.File(dir, "IMG_$ts.jpg") to "image/jpeg"
        }
        val uri = FileProvider.getUriForFile(
            context,
            "${context.packageName}.captureprovider",
            file
        )
        pendingCapture = Triple(file, uri, mime)
        if (mode == "video") {
            captureVideoLauncher.launch(uri)
        } else {
            takePictureLauncher.launch(uri)
        }
    }

    val cameraPermissionLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { granted ->
        val mode = pendingCameraMode
        pendingCameraMode = null
        if (granted && mode != null) {
            startCameraCapture(mode)
        }
    }

    fun launchCameraCapture(mode: String) {
        if (ContextCompat.checkSelfPermission(context, Manifest.permission.CAMERA) ==
            PackageManager.PERMISSION_GRANTED
        ) {
            startCameraCapture(mode)
        } else {
            pendingCameraMode = mode
            cameraPermissionLauncher.launch(Manifest.permission.CAMERA)
        }
    }

    val uploadLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.OpenDocument()
    ) { uri ->
        if (uri != null) {
            viewModel.uploadFile(uri)
        }
    }

    val exportLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.CreateDocument("*/*")
    ) { uri ->
        val file = pendingExportFile
        pendingExportFile = null
        if (uri != null && file != null) {
            viewModel.exportDecryptedFile(file, uri)
        }
    }

    if (showUnlockDialog) {
        val hasBio = remember(volumeId) { viewModel.hasBiometricKey() }
        PassphrasePrompt(
            title = "Unlock \"$vaultName\"",
            message = "Enter your passphrase to unlock this vault on this device.",
            isLoading = isLoading,
            errorMessage = error,
            hasBiometricKey = hasBio,
            onBiometricUnlock = {
                viewModel.createBiometricUnwrapCipher().onSuccess { cipher ->
                    BiometricAuthHelper.authenticateWithCipher(
                        context = context,
                        title = "Unlock \"$vaultName\"",
                        subtitle = "Confirm Class 3 biometrics to unwrap vault key",
                        cipher = cipher,
                        onSuccess = { authedCipher ->
                            viewModel.unlockBiometrically(authedCipher) {
                                showUnlockDialog = false
                            }
                        },
                        onError = { msg -> viewModel.reportError(msg) }
                    )
                }.onFailure { err ->
                    viewModel.reportError(err.message ?: "Biometric key unavailable")
                }
            },
            onConfirmWithRemember = { pass, rememberBio ->
                viewModel.unlockVault(pass, rememberBio)
                showUnlockDialog = false
            },
            onConfirm = { pass ->
                viewModel.unlockVault(pass, false)
                showUnlockDialog = false
            },
            onCancel = { showUnlockDialog = false }
        )
    }

    if (showNewFolderDialog) {
        NewFolderDialog(
            onCreate = { name ->
                showNewFolderDialog = false
                viewModel.createFolder(name)
            },
            onDismiss = { showNewFolderDialog = false }
        )
    }

    pendingDeleteItem?.let { item ->
        ConfirmDeleteDialog(
            title = if (item is AetherItem.Folder) "Delete folder?" else "Delete file?",
            message = "Remove \"${item.name}\" from this vault?",
            confirmLabel = "Delete",
            onConfirm = {
                viewModel.deleteItem(item)
                pendingDeleteItem = null
            },
            onDismiss = { pendingDeleteItem = null }
        )
    }

    previewImage?.let { (fileName, bitmap) ->
        Dialog(onDismissRequest = { viewModel.closeImagePreview() }) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            fileName,
                            style = MaterialTheme.typography.titleMedium,
                            color = palette.text,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis,
                            modifier = Modifier.weight(1f)
                        )
                        IconButton(onClick = { viewModel.closeImagePreview() }) {
                            Icon(Icons.Default.Close, contentDescription = "Close", tint = palette.fog)
                        }
                    }
                    Image(
                        bitmap = bitmap,
                        contentDescription = fileName,
                        contentScale = ContentScale.Fit,
                        modifier = Modifier
                            .fillMaxWidth()
                            .heightIn(max = 380.dp)
                            .clip(RoundedCornerShape(palette.cornerControl))
                            .background(Color(0xFF0E1116))
                    )
                }
            }
        }
    }

    val filtered = remember(items, searchQuery) {
        val q = searchQuery.trim().lowercase()
        if (q.isEmpty()) items else items.filter { it.name.lowercase().contains(q) }
    }

    fun openFile(file: AetherItem.File) {
        when {
            file.isVideoOrAudio -> {
                val encodedName = Uri.encode(file.name)
                navController.navigate("video/${file.id}/$encodedName")
            }
            file.isImage -> {
                val curFolderId = path.lastOrNull()?.id ?: -1L
                navController.navigate("gallery/$volumeId/${file.id}?folderId=$curFolderId")
            }
            else -> {
                pendingExportFile = file
                exportLauncher.launch(file.name)
            }
        }
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            IconButton(onClick = {
                if (!viewModel.navigateUp()) navController.navigateUp()
            }) {
                Icon(Icons.AutoMirrored.Filled.ArrowBack, contentDescription = "Back", tint = palette.text)
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = vaultName,
                    style = MaterialTheme.typography.titleLarge,
                    color = palette.text,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                StatusDot(
                    color = if (isUnlocked) palette.accent else palette.fog,
                    label = if (isUnlocked) "$vaultKind, Unlocked" else "$vaultKind, Locked"
                )
            }
            if (isUnlocked) {
                IconButton(onClick = { gridView = !gridView }) {
                    Icon(
                        imageVector = if (gridView) Icons.AutoMirrored.Filled.ViewList else Icons.Default.GridView,
                        contentDescription = "Toggle layout",
                        tint = palette.fog
                    )
                }
                IconButton(onClick = { viewModel.loadItems() }) {
                    Icon(Icons.Default.Refresh, contentDescription = "Refresh", tint = palette.fog)
                }
                IconButton(onClick = { viewModel.lockVault() }) {
                    Icon(Icons.Default.LockOpen, contentDescription = "Lock vault", tint = palette.brass)
                }
            }
        }

        if (!banner.isNullOrBlank()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(banner ?: "", style = MaterialTheme.typography.bodySmall, color = palette.text, modifier = Modifier.weight(1f))
                    TextButton(onClick = { viewModel.dismissBanner() }) {
                        Text("OK", color = palette.accentText)
                    }
                }
            }
        }

        if (!error.isNullOrBlank()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Text(
                    text = error ?: "",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.danger,
                    modifier = Modifier.padding(12.dp)
                )
            }
        }

        if (!isUnlocked) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(24.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Icon(Icons.Default.Lock, contentDescription = null, tint = palette.fog, modifier = Modifier.size(32.dp))
                    Text(
                        text = "Vault is locked. Unlock it to browse, stream, or upload files.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.fog
                    )
                    Button(
                        onClick = { showUnlockDialog = true },
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                    ) {
                        Text("Unlock vault")
                    }
                }
            }
        } else {
            // Breadcrumbs
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(6.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                path.forEachIndexed { idx, crumb ->
                    if (idx > 0) Text("/", color = palette.fog, style = MaterialTheme.typography.bodySmall)
                    Text(
                        text = crumb.name,
                        style = MaterialTheme.typography.bodySmall,
                        fontWeight = if (idx == path.lastIndex) FontWeight.SemiBold else FontWeight.Normal,
                        color = if (idx == path.lastIndex) palette.text else palette.accentText,
                        modifier = Modifier.clickable { viewModel.navigateToBreadcrumb(idx) }
                    )
                }
            }

            // Action strip
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Button(
                    onClick = { uploadLauncher.launch(arrayOf("*/*")) },
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(palette.cornerControl),
                    colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                ) {
                    Icon(Icons.Default.Upload, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Upload file")
                }
                OutlinedButton(
                    onClick = { showNewFolderDialog = true },
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(palette.cornerControl),
                    border = BorderStroke(1.dp, palette.border)
                ) {
                    Icon(Icons.Default.CreateNewFolder, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.text)
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("New folder", color = palette.text)
                }
            }

            // Direct encrypted capture using system camera (bypasses Gallery / DCIM)
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                OutlinedButton(
                    onClick = { launchCameraCapture("photo") },
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(palette.cornerControl),
                    border = BorderStroke(1.dp, palette.border)
                ) {
                    Icon(Icons.Default.PhotoCamera, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.accentText)
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Take photo", color = palette.text)
                }
                OutlinedButton(
                    onClick = { launchCameraCapture("video") },
                    modifier = Modifier.weight(1f),
                    shape = RoundedCornerShape(palette.cornerControl),
                    border = BorderStroke(1.dp, palette.border)
                ) {
                    Icon(Icons.Default.Videocam, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.accentText)
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Record video", color = palette.text)
                }
            }

            OutlinedTextField(
                value = searchQuery,
                onValueChange = { searchQuery = it },
                placeholder = { Text("Filter this folder...") },
                leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, tint = palette.fog) },
                singleLine = true,
                shape = RoundedCornerShape(palette.cornerControl),
                modifier = Modifier.fillMaxWidth()
            )

            if (isLoading && items.isEmpty()) {
                Box(modifier = Modifier.fillMaxSize(), contentAlignment = Alignment.Center) {
                    CircularProgressIndicator(color = palette.accent)
                }
            } else if (filtered.isEmpty()) {
                CloudyCard(modifier = Modifier.fillMaxWidth()) {
                    Text(
                        text = "No files yet. Tap Upload file to encrypt and store files here.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.fog,
                        modifier = Modifier.padding(24.dp)
                    )
                }
            } else if (gridView) {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.spacedBy(10.dp),
                    contentPadding = PaddingValues(bottom = 16.dp)
                ) {
                    items(filtered.chunked(2)) { pair ->
                        Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                            pair.forEach { item ->
                                BrowserGridTile(
                                    item = item,
                                    thumbnail = (item as? AetherItem.File)?.let { thumbnails[it.id] },
                                    modifier = Modifier.weight(1f),
                                    onClick = {
                                        when (item) {
                                            is AetherItem.Folder -> viewModel.enterFolder(item)
                                            is AetherItem.File -> openFile(item)
                                        }
                                    }
                                )
                            }
                            if (pair.size == 1) Spacer(modifier = Modifier.weight(1f))
                        }
                    }
                }
            } else {
                LazyColumn(
                    modifier = Modifier.fillMaxSize(),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                    contentPadding = PaddingValues(bottom = 16.dp)
                ) {
                    items(filtered, key = { "${it::class.simpleName}-${it.id}" }) { item ->
                        BrowserListRow(
                            item = item,
                            thumbnail = (item as? AetherItem.File)?.let { thumbnails[it.id] },
                            onClick = {
                                when (item) {
                                    is AetherItem.Folder -> viewModel.enterFolder(item)
                                    is AetherItem.File -> openFile(item)
                                }
                            },
                            onDownload = {
                                if (item is AetherItem.File) {
                                    pendingExportFile = item
                                    exportLauncher.launch(item.name)
                                }
                            },
                            onTogglePin = {
                                if (item is AetherItem.File) {
                                    viewModel.toggleFilePinned(item)
                                }
                            },
                            onDelete = { pendingDeleteItem = item }
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun BrowserGridTile(
    item: AetherItem,
    thumbnail: ImageBitmap?,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    val palette = LocalAetherPalette.current
    CloudyCard(modifier = modifier, onClick = onClick) {
        Column(modifier = Modifier.padding(12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(92.dp)
                    .clip(RoundedCornerShape(palette.cornerControl))
                    .background(palette.surfaceWell),
                contentAlignment = Alignment.Center
            ) {
                if (thumbnail != null) {
                    Image(
                        bitmap = thumbnail,
                        contentDescription = item.name,
                        contentScale = ContentScale.Crop,
                        modifier = Modifier.fillMaxSize()
                    )
                } else {
                    val icon = when (item) {
                        is AetherItem.Folder -> Icons.Default.Folder
                        is AetherItem.File -> when {
                            item.isVideoOrAudio -> Icons.Default.PlayArrow
                            item.isImage -> Icons.Default.Image
                            else -> Icons.AutoMirrored.Filled.InsertDriveFile
                        }
                    }
                    Icon(
                        imageVector = icon,
                        contentDescription = null,
                        tint = palette.accentText,
                        modifier = Modifier.size(30.dp)
                    )
                }
            }
            Text(
                text = item.name,
                style = MaterialTheme.typography.bodyMedium,
                fontWeight = FontWeight.Medium,
                color = palette.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                Text(
                    text = if (item is AetherItem.File) item.size else "Folder",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.fog
                )
                if (item is AetherItem.File && item.isPinned) {
                    Icon(
                        Icons.Default.CloudDone,
                        contentDescription = "Offline pinned",
                        tint = palette.accentText,
                        modifier = Modifier.size(14.dp)
                    )
                }
            }
        }
    }
}

@Composable
private fun BrowserListRow(
    item: AetherItem,
    thumbnail: ImageBitmap?,
    onClick: () -> Unit,
    onDownload: () -> Unit,
    onTogglePin: () -> Unit,
    onDelete: () -> Unit
) {
    val palette = LocalAetherPalette.current
    CloudyCard(modifier = Modifier.fillMaxWidth(), onClick = onClick) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(40.dp)
                    .clip(RoundedCornerShape(palette.cornerControl))
                    .background(palette.surfaceWell),
                contentAlignment = Alignment.Center
            ) {
                if (thumbnail != null) {
                    Image(
                        bitmap = thumbnail,
                        contentDescription = item.name,
                        contentScale = ContentScale.Crop,
                        modifier = Modifier.fillMaxSize()
                    )
                } else {
                    val icon = when (item) {
                        is AetherItem.Folder -> Icons.Default.Folder
                        is AetherItem.File -> when {
                            item.isVideoOrAudio -> Icons.Default.PlayArrow
                            item.isImage -> Icons.Default.Image
                            else -> Icons.AutoMirrored.Filled.InsertDriveFile
                        }
                    }
                    Icon(icon, contentDescription = null, tint = palette.accentText)
                }
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = item.name,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.text,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Text(
                        text = if (item is AetherItem.File) item.size else "Folder",
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.fog
                    )
                    if (item is AetherItem.File && item.isPinned) {
                        Text(
                            text = "Offline",
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.accentText
                        )
                    }
                    if (item is AetherItem.File && !item.conflictLabel.isNullOrBlank()) {
                        Text(
                            text = "Conflict copy",
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.brass
                        )
                    }
                }
            }
            if (item is AetherItem.File) {
                IconButton(onClick = onTogglePin) {
                    Icon(
                        imageVector = if (item.isPinned) Icons.Default.CloudDone else Icons.Default.CloudDownload,
                        contentDescription = if (item.isPinned) "Unpin offline" else "Pin for offline",
                        tint = if (item.isPinned) palette.accentText else palette.fog
                    )
                }
                IconButton(onClick = onDownload) {
                    Icon(Icons.Default.Download, contentDescription = "Save copy", tint = palette.fog)
                }
            }
            IconButton(onClick = onDelete) {
                Icon(Icons.Default.DeleteOutline, contentDescription = "Delete", tint = palette.danger)
            }
        }
    }
}

@Composable
private fun NewFolderDialog(onCreate: (String) -> Unit, onDismiss: () -> Unit) {
    val palette = LocalAetherPalette.current
    var name by remember { mutableStateOf("") }
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = { Text("New folder", style = MaterialTheme.typography.titleLarge, color = palette.text) },
        text = {
            OutlinedTextField(
                value = name,
                onValueChange = { name = it },
                label = { Text("Folder name") },
                singleLine = true,
                shape = RoundedCornerShape(palette.cornerControl),
                modifier = Modifier.fillMaxWidth()
            )
        },
        confirmButton = {
            Button(
                onClick = { onCreate(name) },
                enabled = name.isNotBlank(),
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
            ) {
                Text("Create")
            }
        },
        dismissButton = {
            OutlinedButton(onClick = onDismiss, shape = RoundedCornerShape(palette.cornerControl)) {
                Text("Cancel", color = palette.text)
            }
        }
    )
}
