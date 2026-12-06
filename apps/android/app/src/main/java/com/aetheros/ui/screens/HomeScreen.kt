package com.aetheros.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.InsertDriveFile
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.navigation.NavController
import com.aetheros.nativebridge.EngineFile
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.CreateVaultDialog
import com.aetheros.ui.components.PassphrasePrompt
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.theme.LocalAetherPalette

@Composable
fun HomeScreen(
    navController: NavController,
    onNavigateTab: (String) -> Unit,
    viewModel: VolumesViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val vaults by viewModel.vaults.collectAsState()
    val providers by viewModel.providers.collectAsState()
    val recentFiles by viewModel.recentFiles.collectAsState()
    val desktopStatus by viewModel.desktopStatus.collectAsState()
    val pairedPeers by viewModel.pairedPeers.collectAsState()
    val isBusy by viewModel.isBusy.collectAsState()
    val dialogError by viewModel.dialogError.collectAsState()

    var searchQuery by remember { mutableStateOf("") }
    var showCreateDialog by remember { mutableStateOf(false) }
    var unlockTarget by remember { mutableStateOf<EngineVolume?>(null) }

    val openCount = remember(vaults) { vaults.count { it.unlocked } }
    val activePeerCount = remember(pairedPeers) { pairedPeers.count { !it.revoked } }
    val hasPeerSync = desktopStatus.paired || activePeerCount > 0 || providers.any { it.kind == "peer" }
    val statusLabel = when {
        vaults.isEmpty() -> "No vaults"
        openCount == 0 -> "All locked"
        else -> "$openCount open"
    }

    val filteredVaults = remember(vaults, searchQuery) {
        val q = searchQuery.trim().lowercase()
        (if (q.isEmpty()) vaults else vaults.filter { it.name.lowercase().contains(q) }).take(4)
    }

    val filteredRecent = remember(recentFiles, searchQuery) {
        val q = searchQuery.trim().lowercase()
        if (q.isEmpty()) recentFiles else recentFiles.filter {
            it.name.lowercase().contains(q) || it.volumeName.lowercase().contains(q)
        }
    }

    if (showCreateDialog) {
        CreateVaultDialog(
            providers = providers,
            isCreating = isBusy,
            errorMessage = dialogError,
            onCreate = { name, desc, kind, providerId, pass ->
                viewModel.createVault(name, desc, kind, providerId, pass) { newId ->
                    showCreateDialog = false
                    navController.navigate("browser/$newId")
                }
            },
            onDismiss = {
                viewModel.clearDialogError()
                showCreateDialog = false
            }
        )
    }

    unlockTarget?.let { target ->
        PassphrasePrompt(
            title = "Unlock \"${target.name}\"",
            message = "Enter your passphrase to unlock this vault on this device.",
            isLoading = isBusy,
            errorMessage = dialogError,
            onConfirm = { pass ->
                viewModel.unlockVault(target.id, pass) {
                    unlockTarget = null
                    navController.navigate("browser/${target.id}")
                }
            },
            onCancel = {
                viewModel.clearDialogError()
                unlockTarget = null
            }
        )
    }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(bottom = 16.dp)
    ) {
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = "Home",
                    style = MaterialTheme.typography.headlineSmall,
                    color = palette.text
                )
                Surface(
                    shape = RoundedCornerShape(palette.cornerControl),
                    color = palette.surfaceWell,
                    border = BorderStroke(1.dp, palette.border)
                ) {
                    StatusDot(
                        color = if (openCount > 0) palette.brass else palette.fog,
                        label = statusLabel,
                        modifier = Modifier.padding(horizontal = 10.dp, vertical = 6.dp)
                    )
                }
            }
        }

        item {
            OutlinedTextField(
                value = searchQuery,
                onValueChange = { searchQuery = it },
                placeholder = { Text("Search files and vaults...") },
                leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, tint = palette.fog) },
                singleLine = true,
                shape = RoundedCornerShape(palette.cornerControl),
                modifier = Modifier.fillMaxWidth()
            )
        }

        if (hasPeerSync) {
            item {
                CloudyCard(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 14.dp, vertical = 10.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        StatusDot(
                            color = if (!desktopStatus.paired || desktopStatus.online) palette.accent else palette.fog,
                            label = if (desktopStatus.paired) {
                                if (desktopStatus.online) "Peer online (${desktopStatus.latencyMs ?: 0} ms)" else "Peer offline"
                            } else {
                                when {
                                    activePeerCount == 1 -> "1 paired peer"
                                    activePeerCount > 1 -> "$activePeerCount paired peers"
                                    else -> "Peer storage linked"
                                }
                            }
                        )
                        TextButton(onClick = { viewModel.syncWithDesktop() }, enabled = !isBusy) {
                            Icon(Icons.Default.Sync, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.accentText)
                            Spacer(modifier = Modifier.width(4.dp))
                            Text("Sync now", color = palette.accentText)
                        }
                    }
                }
            }
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(10.dp)
            ) {
                HomeQuickTile(
                    icon = Icons.Default.Add,
                    label = "New vault",
                    highlighted = true,
                    modifier = Modifier.weight(1f),
                    onClick = {
                        viewModel.clearDialogError()
                        showCreateDialog = true
                    }
                )
                HomeQuickTile(
                    icon = Icons.Default.Folder,
                    label = "All vaults",
                    highlighted = false,
                    modifier = Modifier.weight(1f),
                    onClick = { onNavigateTab("vaults") }
                )
                HomeQuickTile(
                    icon = Icons.Default.Cloud,
                    label = "Providers",
                    highlighted = false,
                    modifier = Modifier.weight(1f),
                    onClick = { onNavigateTab("providers") }
                )
            }
        }

        item {
            val totalBytes = recentFiles.sumOf { it.sizeBytes }
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = "Encrypted storage",
                            style = MaterialTheme.typography.titleMedium,
                            color = palette.text
                        )
                        Text(
                            text = "${vaults.size} vaults, ${providers.size} providers",
                            style = MaterialTheme.typography.bodySmall,
                            color = palette.fog
                        )
                    }
                    LinearProgressIndicator(
                        progress = { if (vaults.isEmpty()) 0.0f else ((recentFiles.size.coerceAtLeast(1)).toFloat() / 20f).coerceIn(0.08f, 1f) },
                        modifier = Modifier
                            .fillMaxWidth()
                            .height(6.dp)
                            .clip(RoundedCornerShape(4.dp)),
                        color = palette.accent,
                        trackColor = palette.surfaceWell
                    )
                    Text(
                        text = "${formatBytesHome(totalBytes)} indexed across open vaults",
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.fog
                    )
                }
            }
        }

        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "Vaults",
                    style = MaterialTheme.typography.titleMedium,
                    color = palette.text
                )
                if (vaults.isNotEmpty()) {
                    TextButton(onClick = { onNavigateTab("vaults") }) {
                        Text("View more", color = palette.accentText)
                    }
                }
            }
        }

        item {
            if (filteredVaults.isEmpty()) {
                CloudyCard(modifier = Modifier.fillMaxWidth()) {
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(22.dp),
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Text(
                            text = "No vaults yet. Create a vault or pair Desktop in Settings.",
                            style = MaterialTheme.typography.bodyMedium,
                            color = palette.fog
                        )
                    }
                }
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    filteredVaults.chunked(2).forEach { pair ->
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp)
                        ) {
                            pair.forEach { vault ->
                                HomeVaultTile(
                                    vault = vault,
                                    modifier = Modifier.weight(1f),
                                    onClick = {
                                        if (vault.unlocked) {
                                            navController.navigate("browser/${vault.id}")
                                        } else {
                                            viewModel.clearDialogError()
                                            unlockTarget = vault
                                        }
                                    }
                                )
                            }
                            if (pair.size == 1) {
                                Spacer(modifier = Modifier.weight(1f))
                            }
                        }
                    }
                }
            }
        }

        item {
            Text(
                text = "Recent files",
                style = MaterialTheme.typography.titleMedium,
                color = palette.text
            )
        }

        item {
            if (filteredRecent.isEmpty()) {
                CloudyCard(modifier = Modifier.fillMaxWidth()) {
                    Text(
                        text = if (openCount == 0) {
                            "Unlock a vault to see your recent files."
                        } else {
                            "No files yet. Open a vault to encrypt and upload files."
                        },
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.fog,
                        modifier = Modifier.padding(20.dp)
                    )
                }
            } else {
                CloudyCard(modifier = Modifier.fillMaxWidth()) {
                    Column {
                        filteredRecent.forEachIndexed { idx, file ->
                            if (idx > 0) {
                                HorizontalDivider(color = palette.divider)
                            }
                            HomeRecentFileRow(
                                file = file,
                                onClick = {
                                    val lowerName = file.name.lowercase()
                                    val isImg = file.mimeType.startsWith("image/") ||
                                        listOf(".png", ".jpg", ".jpeg", ".webp", ".gif", ".bmp")
                                            .any { lowerName.endsWith(it) }
                                    if (file.mimeType.startsWith("video/") || file.mimeType.startsWith("audio/")) {
                                        val encodedName = android.net.Uri.encode(file.name)
                                        navController.navigate("video/${file.id}/$encodedName")
                                    } else if (isImg) {
                                        val fid = file.folderId ?: -1L
                                        navController.navigate("gallery/${file.volumeId}/${file.id}?folderId=$fid")
                                    } else {
                                        navController.navigate("browser/${file.volumeId}")
                                    }
                                }
                            )
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun HomeQuickTile(
    icon: ImageVector,
    label: String,
    highlighted: Boolean,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    val palette = LocalAetherPalette.current
    Surface(
        modifier = modifier.height(74.dp),
        onClick = onClick,
        shape = RoundedCornerShape(palette.cornerCard),
        color = if (highlighted) palette.primaryBtnBg else palette.surface,
        border = if (highlighted) null else BorderStroke(1.dp, palette.border)
    ) {
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(horizontal = 10.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.SpaceBetween,
            horizontalAlignment = Alignment.Start
        ) {
            Icon(
                imageVector = icon,
                contentDescription = label,
                tint = if (highlighted) palette.primaryBtnFg else palette.text,
                modifier = Modifier.size(20.dp)
            )
            Text(
                text = label,
                style = MaterialTheme.typography.labelMedium,
                color = if (highlighted) palette.primaryBtnFg else palette.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
        }
    }
}

@Composable
private fun HomeVaultTile(
    vault: EngineVolume,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    val palette = LocalAetherPalette.current
    CloudyCard(modifier = modifier, onClick = onClick) {
        Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically
            ) {
                Box(
                    modifier = Modifier
                        .size(36.dp)
                        .clip(RoundedCornerShape(palette.cornerControl))
                        .background(if (vault.unlocked) palette.accentSoft else palette.surfaceWell),
                    contentAlignment = Alignment.Center
                ) {
                    Icon(
                        imageVector = if (vault.unlocked) Icons.Default.LockOpen else Icons.Default.Lock,
                        contentDescription = null,
                        tint = if (vault.unlocked) palette.accentText else palette.fog,
                        modifier = Modifier.size(18.dp)
                    )
                }
                StatusDot(
                    color = if (vault.unlocked) palette.accent else palette.fog,
                    label = if (vault.unlocked) "Unlocked" else "Locked"
                )
            }
            Text(
                text = vault.name,
                style = MaterialTheme.typography.titleMedium,
                color = palette.text,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis
            )
            Text(
                text = vault.kindLabel,
                style = MaterialTheme.typography.bodySmall,
                color = palette.fog,
                maxLines = 1
            )
        }
    }
}

@Composable
private fun HomeRecentFileRow(
    file: EngineFile,
    onClick: () -> Unit
) {
    val palette = LocalAetherPalette.current
    val isMedia = file.mimeType.startsWith("video/") || file.mimeType.startsWith("audio/")
    Surface(onClick = onClick, color = Color.Transparent) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 14.dp, vertical = 12.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(36.dp)
                    .clip(RoundedCornerShape(palette.cornerControl))
                    .background(palette.surfaceWell),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = if (isMedia) Icons.Default.PlayArrow else Icons.AutoMirrored.Filled.InsertDriveFile,
                    contentDescription = null,
                    tint = palette.accentText,
                    modifier = Modifier.size(18.dp)
                )
            }
            Column(modifier = Modifier.weight(1f)) {
                Text(
                    text = file.name,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.text,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
                Text(
                    text = "${file.volumeName} (${formatBytesHome(file.sizeBytes)})",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.fog,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis
                )
            }
        }
    }
}

private fun formatBytesHome(bytes: Long): String {
    return when {
        bytes < 1024 -> "$bytes B"
        bytes < 1024 * 1024 -> "${bytes / 1024} KB"
        bytes < 1024L * 1024 * 1024 -> String.format("%.1f MB", bytes / (1024.0 * 1024.0))
        else -> String.format("%.2f GB", bytes / (1024.0 * 1024.0 * 1024.0))
    }
}
