package com.aetheros.ui.screens

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.Bitmap
import android.os.Build
import android.provider.MediaStore
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.IntentSenderRequest
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Computer
import androidx.compose.material.icons.filled.Fingerprint
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.QrCode2
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import com.aetheros.nativebridge.BiometricAuthHelper
import com.aetheros.sync.CameraBackupWorker
import com.aetheros.ui.PortraitCaptureActivity
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.theme.AccentPreset
import com.aetheros.ui.theme.CornerPreset
import com.aetheros.ui.theme.FontFamilyPreset
import com.aetheros.ui.theme.FontSizePreset
import com.aetheros.ui.theme.FontStylePreset
import com.aetheros.ui.theme.FontWeightPreset
import com.aetheros.ui.theme.LocalAetherPalette
import com.aetheros.ui.theme.ThemeMode
import com.google.zxing.BarcodeFormat
import com.google.zxing.qrcode.QRCodeWriter
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SettingsScreen(
    viewModel: SettingsViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current
    val appearance by viewModel.appearance.collectAsState()
    val desktopStatus by viewModel.desktopStatus.collectAsState()
    val pairedPeers by viewModel.pairedPeers.collectAsState()
    val generatedPairing by viewModel.generatedPairing.collectAsState()
    val peerHostEnabled by viewModel.peerHostEnabled.collectAsState()
    val engineInfo by viewModel.engineInfo.collectAsState()
    val providers by viewModel.providers.collectAsState()
    val vaults by viewModel.vaults.collectAsState()
    val cameraBackup by viewModel.cameraBackupConfig.collectAsState()
    val syncBusy by viewModel.syncBusy.collectAsState()
    val syncMessage by viewModel.syncMessage.collectAsState()
    val syncError by viewModel.syncError.collectAsState()

    var pairingInput by remember { mutableStateOf("") }
    var preferDirectPairing by remember { mutableStateOf(false) }
    var biometricNote by remember { mutableStateOf<String?>(null) }
    var backupNote by remember { mutableStateOf<String?>(null) }

    val cameraMediaPermLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestMultiplePermissions()
    ) { grants ->
        if (grants.values.any { it }) {
            backupNote = null
            viewModel.setCameraBackupEnabled(context, true)
        } else {
            backupNote = "Media read permission denied"
        }
    }

    val freeUpDeleteLauncher = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.StartIntentSenderForResult()
    ) { res ->
        if (res.resultCode == android.app.Activity.RESULT_OK) {
            backupNote = "Freed up backed-up camera copies"
        }
    }

    val notifPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) {
        viewModel.togglePeerHostService(context, true)
    }

    var pairingScannerError by remember { mutableStateOf<String?>(null) }

    val qrLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        val contents = result.contents
        if (!contents.isNullOrBlank()) {
            pairingScannerError = null
            pairingInput = contents
            viewModel.pairWithDesktop(contents) {
                pairingInput = ""
            }
        }
    }

    fun startPortraitQrScan() {
        val opts = ScanOptions().apply {
            setCaptureActivity(PortraitCaptureActivity::class.java)
            setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            setPrompt("Scan the pairing QR in Aether Settings")
            setBeepEnabled(false)
            setOrientationLocked(true)
            setBarcodeImageEnabled(false)
        }
        qrLauncher.launch(opts)
    }

    val cameraPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { granted ->
        if (granted) {
            pairingScannerError = null
            startPortraitQrScan()
        } else {
            pairingScannerError = "Camera permission is required to scan the pairing QR code."
        }
    }

    LazyColumn(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(bottom = 24.dp)
    ) {
        item {
            Text("Settings", style = MaterialTheme.typography.headlineSmall, color = palette.text)
        }

        // Section 1: Desktop & Tailscale Sync (QR Pairing)
        item {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(10.dp)
                    ) {
                        Box(
                            modifier = Modifier
                                .size(38.dp)
                                .clip(RoundedCornerShape(palette.cornerControl))
                                .background(palette.accentSoft),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(Icons.Default.Computer, contentDescription = null, tint = palette.accentText)
                        }
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Peer & Desktop sync (P2P)", style = MaterialTheme.typography.titleMedium, color = palette.text)
                            Text(
                                "Pair with another phone or Aether Desktop to sync cloud links, vaults, and local folders automatically over embedded P2P or Tailscale.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                    }

                    HorizontalDivider(color = palette.divider)

                    val hasPeerSync = desktopStatus.paired || pairedPeers.any { !it.revoked } || providers.any { it.kind == "peer" }
                    if (desktopStatus.paired) {
                        StatusDot(
                            color = if (desktopStatus.online) palette.accent else palette.fog,
                            label = if (desktopStatus.online) {
                                "Host online (${desktopStatus.latencyMs ?: 0} ms)"
                            } else {
                                "Host offline (cloud vaults remain accessible)"
                            }
                        )
                        desktopStatus.peerUrl?.let { url ->
                            Text(
                                text = url,
                                style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                                color = palette.fog
                            )
                        }
                        desktopStatus.lastSyncAt?.let { synced ->
                            Text(
                                text = "Last synced: ${synced.take(19)}",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            Button(
                                onClick = { viewModel.syncNow() },
                                enabled = !syncBusy,
                                modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(palette.cornerControl),
                                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                            ) {
                                Icon(Icons.Default.Sync, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(modifier = Modifier.width(6.dp))
                                Text(if (syncBusy) "Syncing..." else "Sync now")
                            }
                            OutlinedButton(
                                onClick = { viewModel.unpairDesktop() },
                                enabled = !syncBusy,
                                shape = RoundedCornerShape(palette.cornerControl),
                                border = BorderStroke(1.dp, palette.danger)
                            ) {
                                Text("Unpair", color = palette.danger)
                            }
                        }
                    } else {
                        if (hasPeerSync) {
                            Button(
                                onClick = { viewModel.syncNow() },
                                enabled = !syncBusy,
                                modifier = Modifier.fillMaxWidth(),
                                shape = RoundedCornerShape(palette.cornerControl),
                                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                            ) {
                                Icon(Icons.Default.Sync, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(modifier = Modifier.width(6.dp))
                                Text(if (syncBusy) "Syncing..." else "Sync now")
                            }
                        }

                        Button(
                            onClick = {
                                val hasCam = ContextCompat.checkSelfPermission(
                                    context,
                                    Manifest.permission.CAMERA
                                ) == PackageManager.PERMISSION_GRANTED
                                if (hasCam) {
                                    startPortraitQrScan()
                                } else {
                                    cameraPermLauncher.launch(Manifest.permission.CAMERA)
                                }
                            },
                            enabled = !syncBusy,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(palette.cornerControl),
                            colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        ) {
                            Icon(Icons.Default.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(modifier = Modifier.width(8.dp))
                            Text("Scan Peer / Desktop QR code")
                        }

                        OutlinedTextField(
                            value = pairingInput,
                            onValueChange = { pairingInput = it },
                            label = { Text("Or paste pairing code") },
                            placeholder = { Text("aether-pair://...") },
                            singleLine = true,
                            shape = RoundedCornerShape(palette.cornerControl),
                            modifier = Modifier.fillMaxWidth()
                        )

                        OutlinedButton(
                            onClick = {
                                if (pairingInput.isNotBlank()) {
                                    viewModel.pairWithDesktop(pairingInput) {
                                        pairingInput = ""
                                    }
                                }
                            },
                            enabled = !syncBusy && pairingInput.isNotBlank(),
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(palette.cornerControl),
                            border = BorderStroke(1.dp, palette.border)
                        ) {
                            Text(if (syncBusy) "Pairing..." else "Pair using code", color = palette.text)
                        }
                    }

                    if (!syncMessage.isNullOrBlank()) {
                        Text(syncMessage ?: "", style = MaterialTheme.typography.bodySmall, color = palette.accentText)
                    }
                    val visibleError = syncError ?: pairingScannerError
                    if (!visibleError.isNullOrBlank()) {
                        Surface(
                            shape = RoundedCornerShape(palette.cornerControl),
                            color = palette.danger.copy(alpha = 0.12f),
                            border = BorderStroke(1.dp, palette.danger),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Text(
                                text = visibleError,
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.danger,
                                modifier = Modifier.padding(10.dp)
                            )
                        }
                    }

                    HorizontalDivider(color = palette.divider)

                    Text("Pair another device (Hybrid)", style = MaterialTheme.typography.titleSmall, color = palette.text)
                    Text(
                        "Mint a single-use 2-minute QR to authorize another phone or PC via Desktop (when online) or directly over Phone-to-Phone Tailscale.",
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.fog
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        OptionChip(
                            label = "Auto (Desktop or Direct)",
                            selected = !preferDirectPairing,
                            onClick = { preferDirectPairing = false }
                        )
                        OptionChip(
                            label = "Direct Phone-to-Phone",
                            selected = preferDirectPairing,
                            onClick = { preferDirectPairing = true }
                        )
                    }

                    OutlinedButton(
                        onClick = {
                            biometricNote = null
                            BiometricAuthHelper.authenticate(
                                context = context,
                                title = "Authorize new device",
                                subtitle = "Verify fingerprint or device PIN to export a pairing QR",
                                onSuccess = { viewModel.generateDevicePairingCode(preferDirectPairing) },
                                onError = { msg -> biometricNote = msg }
                            )
                        },
                        enabled = !syncBusy,
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.accent),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(Icons.Default.Fingerprint, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.accentText)
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Pair additional device (Biometric)", color = palette.accentText)
                    }

                    if (!biometricNote.isNullOrBlank()) {
                        Text(biometricNote ?: "", style = MaterialTheme.typography.bodySmall, color = palette.danger)
                    }

                    generatedPairing?.let { gp ->
                        Surface(
                            shape = RoundedCornerShape(palette.cornerControl),
                            color = palette.surfaceWell,
                            border = BorderStroke(1.dp, palette.border),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Column(
                                modifier = Modifier.padding(12.dp),
                                horizontalAlignment = Alignment.CenterHorizontally,
                                verticalArrangement = Arrangement.spacedBy(8.dp)
                            ) {
                                Text(
                                    text = if (gp.mode == "desktop_delegated") {
                                        "Trusted via Desktop: ${gp.hostName}"
                                    } else {
                                        "Direct Phone-to-Phone: ${gp.hostName}"
                                    },
                                    style = MaterialTheme.typography.labelMedium,
                                    color = palette.accentText
                                )
                                QrCodeImage(
                                    content = gp.pairingUri,
                                    modifier = Modifier.size(180.dp)
                                )
                                Text(
                                    text = "Expires ${gp.expiresAt.take(19)}",
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.fog
                                )
                                Row(
                                    modifier = Modifier.fillMaxWidth(),
                                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                                ) {
                                    OutlinedButton(
                                        onClick = {
                                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                            cm?.setPrimaryClip(ClipData.newPlainText("Pairing code", gp.pairingUri))
                                            biometricNote = null
                                        },
                                        modifier = Modifier.weight(1f),
                                        shape = RoundedCornerShape(palette.cornerControl)
                                    ) {
                                        Icon(Icons.Default.QrCode2, contentDescription = null, modifier = Modifier.size(16.dp))
                                        Spacer(modifier = Modifier.width(4.dp))
                                        Text("Copy URI")
                                    }
                                    TextButton(onClick = { viewModel.clearGeneratedPairingCode() }) {
                                        Text("Dismiss", color = palette.fog)
                                    }
                                }
                            }
                        }
                    }

                    if (pairedPeers.isNotEmpty()) {
                        HorizontalDivider(color = palette.divider)
                        Text("Paired devices", style = MaterialTheme.typography.titleSmall, color = palette.text)
                        pairedPeers.forEach { peer ->
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Column(modifier = Modifier.weight(1f)) {
                                    Text(peer.deviceName, style = MaterialTheme.typography.bodyMedium, color = palette.text)
                                    StatusDot(
                                        color = if (peer.revoked) palette.danger else palette.accent,
                                        label = peer.pairedVia ?: if (peer.revoked) "Revoked" else "Paired"
                                    )
                                }
                                if (!peer.revoked && !peer.deviceId.startsWith("desktop:")) {
                                    TextButton(onClick = { viewModel.revokePairedPeer(peer.deviceId) }) {
                                        Text("Revoke", color = palette.danger)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // Section 2: Auto Camera Backup
        item {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Auto Camera Backup", style = MaterialTheme.typography.titleMedium, color = palette.text)
                            Text(
                                "Watch DCIM/Camera and encrypt new photos & videos into your vault.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                        Switch(
                            checked = cameraBackup.enabled,
                            onCheckedChange = { enable ->
                                if (enable) {
                                    if (CameraBackupWorker.hasMediaPermission(context)) {
                                        backupNote = null
                                        viewModel.setCameraBackupEnabled(context, true)
                                    } else {
                                        cameraMediaPermLauncher.launch(CameraBackupWorker.requiredMediaPermissions())
                                    }
                                } else {
                                    viewModel.setCameraBackupEnabled(context, false)
                                }
                            }
                        )
                    }

                    if (vaults.isNotEmpty()) {
                        Text("Destination vault", style = MaterialTheme.typography.labelLarge, color = palette.text)
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp)
                        ) {
                            vaults.forEach { vault ->
                                OptionChip(
                                    label = vault.name,
                                    selected = cameraBackup.targetVolumeId == vault.id,
                                    onClick = { viewModel.setCameraBackupTargetVault(context, vault.id) }
                                )
                            }
                        }
                    }

                    Text(
                        text = buildString {
                            append("Status: ${cameraBackup.lastBackupStatus}")
                            append(" • ${cameraBackup.backedUpTotal} backed up")
                            cameraBackup.lastBackupAt?.let { append(" • ${it.take(19)}") }
                        },
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.fog
                    )

                    if (!backupNote.isNullOrBlank()) {
                        Text(backupNote ?: "", style = MaterialTheme.typography.bodySmall, color = palette.accentText)
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        OutlinedButton(
                            onClick = { viewModel.backupCameraNow(context) },
                            enabled = cameraBackup.enabled && !cameraBackup.targetVolumeId.isNullOrBlank(),
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(palette.cornerControl),
                            border = BorderStroke(1.dp, palette.border)
                        ) {
                            Text("Backup now", color = palette.text)
                        }
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R && cameraBackup.backedUpTotal > 0) {
                            OutlinedButton(
                                onClick = {
                                    val uris = viewModel.backedUpMediaUris(context)
                                    if (uris.isEmpty()) {
                                        backupNote = "No local copies left to remove"
                                    } else {
                                        val pi = MediaStore.createDeleteRequest(context.contentResolver, uris)
                                        freeUpDeleteLauncher.launch(
                                            IntentSenderRequest.Builder(pi.intentSender).build()
                                        )
                                    }
                                },
                                modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(palette.cornerControl),
                                border = BorderStroke(1.dp, palette.border)
                            ) {
                                Text("Free up copies", color = palette.text)
                            }
                        }
                    }
                }
            }
        }

        // Section 3: Appearance & Typography
        item {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text("Appearance and typography", style = MaterialTheme.typography.titleMedium, color = palette.text)
                            Text(
                                "Theme, accent color, font style, slant, weight, size, and corners.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                        OutlinedButton(
                            onClick = { viewModel.resetAppearance() },
                            shape = RoundedCornerShape(palette.cornerControl),
                            border = BorderStroke(1.dp, palette.border),
                            contentPadding = PaddingValues(horizontal = 10.dp, vertical = 4.dp)
                        ) {
                            Text("Reset", color = palette.text, style = MaterialTheme.typography.labelMedium)
                        }
                    }

                    HorizontalDivider(color = palette.divider)

                    Text("Theme", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        ThemeMode.entries.forEach { mode ->
                            OptionChip(
                                label = mode.label,
                                selected = appearance.theme == mode,
                                onClick = { viewModel.setTheme(mode) }
                            )
                        }
                    }

                    Text("Accent color", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        AccentPreset.entries.forEach { preset ->
                            val selected = appearance.accent == preset
                            Surface(
                                onClick = { viewModel.setAccent(preset) },
                                shape = RoundedCornerShape(palette.cornerControl),
                                color = if (selected) preset.swatch.copy(alpha = 0.16f) else palette.surfaceWell,
                                border = BorderStroke(if (selected) 1.5.dp else 1.dp, if (selected) preset.swatch else palette.border)
                            ) {
                                Row(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                                ) {
                                    Box(
                                        modifier = Modifier
                                            .size(10.dp)
                                            .clip(CircleShape)
                                            .background(preset.swatch)
                                    )
                                    Text(preset.label, style = MaterialTheme.typography.labelMedium, color = palette.text)
                                }
                            }
                        }
                    }

                    Text("Font style", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        FontFamilyPreset.entries.forEach { fam ->
                            OptionChip(
                                label = fam.label,
                                selected = appearance.fontFamily == fam,
                                onClick = { viewModel.setFontFamily(fam) }
                            )
                        }
                    }

                    Text("Font slant", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        FontStylePreset.entries.forEach { st ->
                            OptionChip(
                                label = st.label,
                                selected = appearance.fontStyle == st,
                                onClick = { viewModel.setFontStyle(st) }
                            )
                        }
                    }

                    Text("Font weight", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        FontWeightPreset.entries.forEach { wt ->
                            OptionChip(
                                label = wt.label,
                                selected = appearance.fontWeight == wt,
                                onClick = { viewModel.setFontWeight(wt) }
                            )
                        }
                    }

                    Text("Text size", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    FlowRow(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        FontSizePreset.entries.forEach { sz ->
                            OptionChip(
                                label = sz.label,
                                selected = appearance.fontSize == sz,
                                onClick = { viewModel.setFontSize(sz) }
                            )
                        }
                    }

                    Text("Corner style", style = MaterialTheme.typography.labelLarge, color = palette.text)
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        CornerPreset.entries.forEach { c ->
                            OptionChip(
                                label = c.label,
                                selected = appearance.corners == c,
                                onClick = { viewModel.setCorners(c) }
                            )
                        }
                    }

                    Surface(
                        shape = RoundedCornerShape(palette.cornerControl),
                        color = palette.surfaceWell,
                        border = BorderStroke(1.dp, palette.border),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Column(
                            modifier = Modifier.padding(12.dp),
                            verticalArrangement = Arrangement.spacedBy(4.dp)
                        ) {
                            Text(
                                "Live typography preview",
                                style = MaterialTheme.typography.labelMedium,
                                color = palette.accentText
                            )
                            Text(
                                "Unified pure-Rust zero-knowledge storage synced over Tailscale.",
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.text
                            )
                        }
                    }
                }
            }
        }

        // Section 3: Engine & Security
        item {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.padding(16.dp),
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text("Engine and security", style = MaterialTheme.typography.titleMedium, color = palette.text)
                    StatusDot(color = palette.accent, label = "Shared Rust core (${engineInfo.cryptoVersion}), ${providers.size} providers")
                    if (engineInfo.dbPath.isNotEmpty()) {
                        Text(
                            text = engineInfo.dbPath,
                            style = MaterialTheme.typography.bodySmall.copy(fontFamily = FontFamily.Monospace),
                            color = palette.fog
                        )
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column(modifier = Modifier.weight(1f).padding(end = 12.dp)) {
                            Text(
                                "Keep phone-local vaults reachable when screen is off",
                                style = MaterialTheme.typography.bodyMedium,
                                color = palette.text
                            )
                            Text(
                                "Runs a low-power foreground sync service so Desktop and peer phones can fetch local shards.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                        Switch(
                            checked = peerHostEnabled,
                            onCheckedChange = { enabled ->
                                if (enabled && Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                                    notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
                                } else {
                                    viewModel.togglePeerHostService(context, enabled)
                                }
                            }
                        )
                    }
                    OutlinedButton(
                        onClick = { viewModel.lockAllVaults() },
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.brass),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(Icons.Default.Lock, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.brass)
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Lock all vaults", color = palette.brass, fontWeight = FontWeight.Medium)
                    }
                    Text("Aether-OS Android 0.1.0", style = MaterialTheme.typography.bodySmall, color = palette.fog)
                }
            }
        }
    }
}

@Composable
private fun QrCodeImage(content: String, modifier: Modifier = Modifier) {
    val bmpState by produceState<ImageBitmap?>(initialValue = null, content) {
        value = withContext(Dispatchers.Default) {
            runCatching {
                val size = 512
                val matrix = QRCodeWriter().encode(content, BarcodeFormat.QR_CODE, size, size)
                val pixels = IntArray(size * size)
                for (y in 0 until size) {
                    val rowOffset = y * size
                    for (x in 0 until size) {
                        pixels[rowOffset + x] = if (matrix.get(x, y)) android.graphics.Color.BLACK else android.graphics.Color.WHITE
                    }
                }
                Bitmap.createBitmap(pixels, size, size, Bitmap.Config.ARGB_8888).asImageBitmap()
            }.getOrNull()
        }
    }
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(10.dp))
            .background(Color.White)
            .padding(8.dp),
        contentAlignment = Alignment.Center
    ) {
        val img = bmpState
        if (img != null) {
            Image(
                bitmap = img,
                contentDescription = "Pairing QR Code",
                modifier = Modifier.fillMaxSize()
            )
        } else {
            CircularProgressIndicator(modifier = Modifier.size(28.dp))
        }
    }
}

@Composable
private fun OptionChip(
    label: String,
    selected: Boolean,
    onClick: () -> Unit
) {
    val palette = LocalAetherPalette.current
    Surface(
        onClick = onClick,
        shape = RoundedCornerShape(palette.cornerControl),
        color = if (selected) palette.accentSoft else palette.surfaceWell,
        border = BorderStroke(if (selected) 1.5.dp else 1.dp, if (selected) palette.accent else palette.border)
    ) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium,
            color = if (selected) palette.accentText else palette.text,
            modifier = Modifier.padding(horizontal = 12.dp, vertical = 7.dp)
        )
    }
}
