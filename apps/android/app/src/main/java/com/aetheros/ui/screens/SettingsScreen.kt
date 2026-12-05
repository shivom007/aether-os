package com.aetheros.ui.screens

import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Computer
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.QrCodeScanner
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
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
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun SettingsScreen(
    viewModel: SettingsViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val appearance by viewModel.appearance.collectAsState()
    val desktopStatus by viewModel.desktopStatus.collectAsState()
    val engineInfo by viewModel.engineInfo.collectAsState()
    val providers by viewModel.providers.collectAsState()
    val syncBusy by viewModel.syncBusy.collectAsState()
    val syncMessage by viewModel.syncMessage.collectAsState()
    val syncError by viewModel.syncError.collectAsState()

    var pairingInput by remember { mutableStateOf("") }

    val qrLauncher = rememberLauncherForActivityResult(ScanContract()) { result ->
        val contents = result.contents
        if (!contents.isNullOrBlank()) {
            pairingInput = contents
            viewModel.pairWithDesktop(contents) {
                pairingInput = ""
            }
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
                            Text("Desktop and Tailscale sync", style = MaterialTheme.typography.titleMedium, color = palette.text)
                            Text(
                                "Pair with Aether Desktop to transfer cloud links and stream PC local folders over Tailscale.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                    }

                    HorizontalDivider(color = palette.divider)

                    if (desktopStatus.paired) {
                        StatusDot(
                            color = if (desktopStatus.online) palette.accent else palette.fog,
                            label = if (desktopStatus.online) {
                                "Desktop online (${desktopStatus.latencyMs ?: 0} ms)"
                            } else {
                                "Desktop offline (cloud vaults remain accessible)"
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
                        Button(
                            onClick = {
                                val opts = ScanOptions().apply {
                                    setDesiredBarcodeFormats(ScanOptions.QR_CODE)
                                    setPrompt("Scan the pairing QR in Aether Desktop Settings")
                                    setBeepEnabled(false)
                                    setOrientationLocked(false)
                                }
                                qrLauncher.launch(opts)
                            },
                            enabled = !syncBusy,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(palette.cornerControl),
                            colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        ) {
                            Icon(Icons.Default.QrCodeScanner, contentDescription = null, modifier = Modifier.size(18.dp))
                            Spacer(modifier = Modifier.width(8.dp))
                            Text("Scan desktop QR code")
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
                    if (!syncError.isNullOrBlank()) {
                        Text(syncError ?: "", style = MaterialTheme.typography.bodySmall, color = palette.danger)
                    }
                }
            }
        }

        // Section 2: Appearance & Typography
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
