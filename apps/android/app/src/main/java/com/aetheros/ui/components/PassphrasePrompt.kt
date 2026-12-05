package com.aetheros.ui.components

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Fingerprint
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.nativebridge.VolumeHealth
import com.aetheros.ui.theme.LocalAetherPalette

@Composable
fun StatusDot(color: Color, label: String, modifier: Modifier = Modifier) {
    val palette = LocalAetherPalette.current
    Row(
        modifier = modifier,
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(6.dp)
    ) {
        Box(
            modifier = Modifier
                .size(7.dp)
                .clip(CircleShape)
                .background(color)
        )
        Text(
            text = label,
            style = MaterialTheme.typography.bodySmall,
            color = palette.fog
        )
    }
}

@Composable
fun CloudyCard(
    modifier: Modifier = Modifier,
    onClick: (() -> Unit)? = null,
    content: @Composable ColumnScope.() -> Unit
) {
    val palette = LocalAetherPalette.current
    val shape = RoundedCornerShape(palette.cornerCard)
    if (onClick != null) {
        Surface(
            modifier = modifier,
            onClick = onClick,
            shape = shape,
            color = palette.surface,
            border = BorderStroke(1.dp, palette.border),
            shadowElevation = if (palette.isDark) 0.dp else 1.dp
        ) {
            Column(content = content)
        }
    } else {
        Surface(
            modifier = modifier,
            shape = shape,
            color = palette.surface,
            border = BorderStroke(1.dp, palette.border),
            shadowElevation = if (palette.isDark) 0.dp else 1.dp
        ) {
            Column(content = content)
        }
    }
}

@Composable
fun PassphrasePrompt(
    title: String,
    message: String,
    isLoading: Boolean = false,
    errorMessage: String? = null,
    hasBiometricKey: Boolean = false,
    hasRecoveryKit: Boolean = false,
    onBiometricUnlock: (() -> Unit)? = null,
    onRecoverWithKey: ((String) -> Unit)? = null,
    onConfirmWithRemember: ((String, Boolean) -> Unit)? = null,
    onConfirm: (String) -> Unit,
    onCancel: () -> Unit
) {
    val palette = LocalAetherPalette.current
    var useRecoveryMode by remember { mutableStateOf(false) }
    var passphrase by remember { mutableStateOf("") }
    var recoveryKey by remember { mutableStateOf("") }
    var rememberBiometric by remember { mutableStateOf(hasBiometricKey) }

    AlertDialog(
        onDismissRequest = { if (!isLoading) onCancel() },
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text(title, style = MaterialTheme.typography.titleLarge, color = palette.text)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(message, style = MaterialTheme.typography.bodyMedium, color = palette.fog)

                if (hasBiometricKey && onBiometricUnlock != null) {
                    OutlinedButton(
                        onClick = onBiometricUnlock,
                        enabled = !isLoading,
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.accent),
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Icon(
                            Icons.Default.Fingerprint,
                            contentDescription = null,
                            tint = palette.accentText,
                            modifier = Modifier.size(18.dp)
                        )
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Unlock with Biometrics", color = palette.accentText)
                    }
                }

                if (hasRecoveryKit && onRecoverWithKey != null) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        val pBtn = !useRecoveryMode
                        Button(
                            onClick = { useRecoveryMode = false },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(palette.cornerControl),
                            colors = if (pBtn) {
                                ButtonDefaults.buttonColors(containerColor = palette.accentSoft, contentColor = palette.accentText)
                            } else {
                                ButtonDefaults.outlinedButtonColors(contentColor = palette.fog)
                            }
                        ) {
                            Text("Passphrase", maxLines = 1)
                        }
                        Button(
                            onClick = { useRecoveryMode = true },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(palette.cornerControl),
                            colors = if (!pBtn) {
                                ButtonDefaults.buttonColors(containerColor = palette.accentSoft, contentColor = palette.accentText)
                            } else {
                                ButtonDefaults.outlinedButtonColors(contentColor = palette.fog)
                            }
                        ) {
                            Text("Recovery Key", maxLines = 1)
                        }
                    }
                }

                if (useRecoveryMode) {
                    OutlinedTextField(
                        value = recoveryKey,
                        onValueChange = { recoveryKey = it },
                        label = { Text("Recovery Key (AETH-...)") },
                        singleLine = true,
                        enabled = !isLoading,
                        shape = RoundedCornerShape(palette.cornerControl),
                        modifier = Modifier.fillMaxWidth()
                    )
                } else {
                    OutlinedTextField(
                        value = passphrase,
                        onValueChange = { passphrase = it },
                        label = { Text("Passphrase") },
                        singleLine = true,
                        enabled = !isLoading,
                        visualTransformation = PasswordVisualTransformation(),
                        shape = RoundedCornerShape(palette.cornerControl),
                        modifier = Modifier.fillMaxWidth()
                    )
                    if (onConfirmWithRemember != null) {
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Checkbox(
                                checked = rememberBiometric,
                                onCheckedChange = { rememberBiometric = it },
                                enabled = !isLoading
                            )
                            Text(
                                "Enable biometric unlock on this phone",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                    }
                }

                if (!errorMessage.isNullOrBlank()) {
                    Text(
                        text = errorMessage,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.danger
                    )
                }
            }
        },
        confirmButton = {
            val canSubmit = if (useRecoveryMode) recoveryKey.isNotBlank() else passphrase.isNotEmpty()
            Button(
                onClick = {
                    if (useRecoveryMode && onRecoverWithKey != null) {
                        onRecoverWithKey(recoveryKey.trim())
                    } else if (onConfirmWithRemember != null) {
                        onConfirmWithRemember(passphrase, rememberBiometric)
                    } else {
                        onConfirm(passphrase)
                    }
                },
                enabled = !isLoading && canSubmit,
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(
                    containerColor = palette.primaryBtnBg,
                    contentColor = palette.primaryBtnFg
                )
            ) {
                if (isLoading) {
                    CircularProgressIndicator(
                        modifier = Modifier.size(18.dp),
                        strokeWidth = 2.dp,
                        color = palette.primaryBtnFg
                    )
                } else {
                    Text(if (useRecoveryMode) "Recover & Unlock" else "Unlock")
                }
            }
        },
        dismissButton = {
            OutlinedButton(
                onClick = onCancel,
                enabled = !isLoading,
                shape = RoundedCornerShape(palette.cornerControl),
                border = BorderStroke(1.dp, palette.border)
            ) {
                Text("Cancel", color = palette.text)
            }
        }
    )
}

@Composable
fun CreateVaultDialog(
    providers: List<EngineProvider>,
    isCreating: Boolean,
    errorMessage: String?,
    onCreate: (name: String, description: String, kind: String, targetProviderId: Long, passphrase: String) -> Unit,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    var name by remember { mutableStateOf("") }
    var description by remember { mutableStateOf("") }
    var kind by remember { mutableStateOf("single_cloud") }
    var selectedProviderId by remember(providers) { mutableStateOf(providers.firstOrNull()?.id ?: -1L) }
    var passphrase by remember { mutableStateOf("") }

    AlertDialog(
        onDismissRequest = { if (!isCreating) onDismiss() },
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text("Create vault", style = MaterialTheme.typography.titleLarge, color = palette.text)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "Your encryption key stays on your devices and is never sent to any cloud provider.",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.fog
                )
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    val isSingle = kind == "single_cloud"
                    Button(
                        onClick = { kind = "single_cloud" },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = if (isSingle) {
                            ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        } else {
                            ButtonDefaults.outlinedButtonColors(contentColor = palette.text)
                        },
                        border = if (!isSingle) BorderStroke(1.dp, palette.border) else null
                    ) {
                        Text("Single cloud", maxLines = 1)
                    }
                    Button(
                        onClick = { kind = "multi_cloud" },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = if (!isSingle) {
                            ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        } else {
                            ButtonDefaults.outlinedButtonColors(contentColor = palette.text)
                        },
                        border = if (isSingle) BorderStroke(1.dp, palette.border) else null
                    ) {
                        Text("Multi-cloud", maxLines = 1)
                    }
                }

                if (kind == "single_cloud" && providers.isNotEmpty()) {
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("Storage provider", style = MaterialTheme.typography.labelMedium, color = palette.fog)
                        providers.take(4).forEach { prov ->
                            val picked = prov.id == selectedProviderId
                            Surface(
                                onClick = { selectedProviderId = prov.id },
                                shape = RoundedCornerShape(palette.cornerControl),
                                color = if (picked) palette.accentSoft else palette.surfaceWell,
                                border = BorderStroke(1.dp, if (picked) palette.accent else palette.border),
                                modifier = Modifier.fillMaxWidth()
                            ) {
                                Row(
                                    modifier = Modifier.padding(horizontal = 10.dp, vertical = 8.dp),
                                    horizontalArrangement = Arrangement.SpaceBetween,
                                    verticalAlignment = Alignment.CenterVertically
                                ) {
                                    Text(prov.displayName, style = MaterialTheme.typography.bodyMedium, color = palette.text)
                                    Text(prov.kindLabel, style = MaterialTheme.typography.bodySmall, color = palette.fog)
                                }
                            }
                        }
                    }
                }

                OutlinedTextField(
                    value = name,
                    onValueChange = { name = it },
                    label = { Text("Vault name") },
                    placeholder = { Text("Personal vault") },
                    singleLine = true,
                    shape = RoundedCornerShape(palette.cornerControl),
                    modifier = Modifier.fillMaxWidth()
                )
                OutlinedTextField(
                    value = description,
                    onValueChange = { description = it },
                    label = { Text("Note (optional)") },
                    singleLine = true,
                    shape = RoundedCornerShape(palette.cornerControl),
                    modifier = Modifier.fillMaxWidth()
                )
                OutlinedTextField(
                    value = passphrase,
                    onValueChange = { passphrase = it },
                    label = { Text("Passphrase") },
                    singleLine = true,
                    visualTransformation = PasswordVisualTransformation(),
                    shape = RoundedCornerShape(palette.cornerControl),
                    modifier = Modifier.fillMaxWidth()
                )
                if (!errorMessage.isNullOrBlank()) {
                    Text(errorMessage, style = MaterialTheme.typography.bodySmall, color = palette.danger)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = { onCreate(name, description, kind, selectedProviderId, passphrase) },
                enabled = !isCreating && name.isNotBlank() && passphrase.isNotEmpty(),
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(
                    containerColor = palette.primaryBtnBg,
                    contentColor = palette.primaryBtnFg
                )
            ) {
                if (isCreating) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp, color = palette.primaryBtnFg)
                } else {
                    Text("Create and unlock")
                }
            }
        },
        dismissButton = {
            OutlinedButton(
                onClick = onDismiss,
                enabled = !isCreating,
                shape = RoundedCornerShape(palette.cornerControl),
                border = BorderStroke(1.dp, palette.border)
            ) {
                Text("Cancel", color = palette.text)
            }
        }
    )
}

@Composable
fun ConfirmDeleteDialog(
    title: String,
    message: String,
    confirmLabel: String = "Delete",
    onConfirm: () -> Unit,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text(title, style = MaterialTheme.typography.titleLarge, color = palette.text, fontWeight = FontWeight.SemiBold)
        },
        text = {
            Text(message, style = MaterialTheme.typography.bodyMedium, color = palette.fog)
        },
        confirmButton = {
            Button(
                onClick = onConfirm,
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(
                    containerColor = palette.danger,
                    contentColor = Color.White
                )
            ) {
                Text(confirmLabel)
            }
        },
        dismissButton = {
            OutlinedButton(
                onClick = onDismiss,
                shape = RoundedCornerShape(palette.cornerControl),
                border = BorderStroke(1.dp, palette.border)
            ) {
                Text("Cancel", color = palette.text)
            }
        }
    )
}

@Composable
fun RecoveryKitDialog(
    volumeName: String,
    recoveryKey: String,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current
    var copied by remember { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text("Vault Recovery Kit", style = MaterialTheme.typography.titleLarge, color = palette.text)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "Store this single-secret recovery key offline for \"$volumeName\". It unlocks your vault even if you forget your passphrase.",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.fog
                )
                Surface(
                    shape = RoundedCornerShape(palette.cornerControl),
                    color = palette.surfaceWell,
                    border = BorderStroke(1.dp, palette.accent),
                    modifier = Modifier.fillMaxWidth()
                ) {
                    Text(
                        text = recoveryKey,
                        style = MaterialTheme.typography.bodyMedium.copy(
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.SemiBold
                        ),
                        color = palette.accentText,
                        modifier = Modifier.padding(12.dp)
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    OutlinedButton(
                        onClick = {
                            val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                            cm?.setPrimaryClip(ClipData.newPlainText("Recovery Key", recoveryKey))
                            copied = true
                        },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl)
                    ) {
                        Text(if (copied) "Copied" else "Copy")
                    }
                    Button(
                        onClick = {
                            val intent = Intent(Intent.ACTION_SEND).apply {
                                type = "text/plain"
                                putExtra(Intent.EXTRA_SUBJECT, "Aether-OS Recovery Kit — $volumeName")
                                putExtra(
                                    Intent.EXTRA_TEXT,
                                    "Aether-OS Zero-Knowledge Recovery Kit\nVault: $volumeName\nRecovery Key: $recoveryKey\n\nKeep offline in a password manager or printed safe."
                                )
                            }
                            context.startActivity(Intent.createChooser(intent, "Save recovery kit"))
                        },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = palette.primaryBtnBg,
                            contentColor = palette.primaryBtnFg
                        )
                    ) {
                        Text("Share / Save")
                    }
                }
            }
        },
        confirmButton = {
            TextButton(onClick = onDismiss) {
                Text("Done", color = palette.accentText)
            }
        }
    )
}

@Composable
fun VaultHealthDialog(
    vaultName: String,
    health: VolumeHealth?,
    onRepair: () -> Unit,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text("Vault Redundancy & Health", style = MaterialTheme.typography.titleLarge, color = palette.text)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(vaultName, style = MaterialTheme.typography.titleSmall, color = palette.fog)
                if (health == null) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp)
                        Text("Inspecting chunk and shard health...", color = palette.fog)
                    }
                } else {
                    val ok = health.atRiskChunks == 0 && health.corruptedShards == 0 && health.missingShards == 0
                    StatusDot(
                        color = if (ok) palette.accent else palette.brass,
                        label = if (ok) "All chunks meet K redundancy" else "${health.atRiskChunks} chunk(s) below target redundancy"
                    )
                    HorizontalDivider(color = palette.divider)
                    Text("Total encrypted chunks: ${health.totalChunks}", style = MaterialTheme.typography.bodySmall, color = palette.text)
                    Text("Healthy / Total shards: ${health.healthyShards} / ${health.totalShards}", style = MaterialTheme.typography.bodySmall, color = palette.text)
                    Text("Corrupted: ${health.corruptedShards}   Missing: ${health.missingShards}   Pending: ${health.pendingShards}", style = MaterialTheme.typography.bodySmall, color = palette.fog)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = onRepair,
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
            ) {
                Text("Verify & heal")
            }
        },
        dismissButton = {
            OutlinedButton(onClick = onDismiss, shape = RoundedCornerShape(palette.cornerControl)) {
                Text("Close", color = palette.text)
            }
        }
    )
}

@Composable
fun MigrateStorageDialog(
    vault: EngineVolume,
    providers: List<EngineProvider>,
    isMigrating: Boolean,
    errorMessage: String?,
    onMigrate: (kind: String, targetProviderId: Long, k: Int, m: Int) -> Unit,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    var kind by remember { mutableStateOf(vault.kind) }
    var targetPid by remember(providers) { mutableStateOf(vault.targetProviderId ?: providers.firstOrNull()?.id ?: -1L) }
    var kText by remember { mutableStateOf(vault.dataShards.coerceAtLeast(2).toString()) }
    var mText by remember { mutableStateOf(vault.parityShards.coerceAtLeast(1).toString()) }

    AlertDialog(
        onDismissRequest = { if (!isMigrating) onDismiss() },
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = {
            Text("Migrate \"${vault.name}\"", style = MaterialTheme.typography.titleLarge, color = palette.text)
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    "Re-encode and relocate encrypted chunks between single-provider (1+0) and distributed Reed-Solomon (K+M) profiles. Old shards are queued for cleanup automatically.",
                    style = MaterialTheme.typography.bodySmall,
                    color = palette.fog
                )
                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    val isSingle = kind == "single_cloud"
                    Button(
                        onClick = { kind = "single_cloud" },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = if (isSingle) ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        else ButtonDefaults.outlinedButtonColors(contentColor = palette.text),
                        border = if (!isSingle) BorderStroke(1.dp, palette.border) else null
                    ) { Text("Single (1+0)") }
                    Button(
                        onClick = { kind = "multi_cloud" },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = if (!isSingle) ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
                        else ButtonDefaults.outlinedButtonColors(contentColor = palette.text),
                        border = if (isSingle) BorderStroke(1.dp, palette.border) else null
                    ) { Text("Multi (K+M)") }
                }

                if (kind == "single_cloud") {
                    Text("Target storage provider", style = MaterialTheme.typography.labelMedium, color = palette.fog)
                    providers.forEach { p ->
                        val selected = targetPid == p.id
                        OutlinedButton(
                            onClick = { targetPid = p.id },
                            shape = RoundedCornerShape(palette.cornerControl),
                            border = BorderStroke(if (selected) 1.5.dp else 1.dp, if (selected) palette.accent else palette.border),
                            modifier = Modifier.fillMaxWidth()
                        ) {
                            Text(
                                "${p.displayName} (${p.kind})",
                                color = if (selected) palette.accentText else palette.text
                            )
                        }
                    }
                } else {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedTextField(
                            value = kText,
                            onValueChange = { kText = it.filter(Char::isDigit) },
                            label = { Text("Data shards (K)") },
                            singleLine = true,
                            modifier = Modifier.weight(1f)
                        )
                        OutlinedTextField(
                            value = mText,
                            onValueChange = { mText = it.filter(Char::isDigit) },
                            label = { Text("Parity (M)") },
                            singleLine = true,
                            modifier = Modifier.weight(1f)
                        )
                    }
                }

                if (!errorMessage.isNullOrBlank()) {
                    Text(errorMessage, style = MaterialTheme.typography.bodySmall, color = palette.danger)
                }
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    val k = kText.toIntOrNull()?.coerceAtLeast(1) ?: 10
                    val m = mText.toIntOrNull()?.coerceAtLeast(0) ?: 4
                    onMigrate(kind, targetPid, k, m)
                },
                enabled = !isMigrating && (kind != "single_cloud" || targetPid > 0),
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
            ) {
                if (isMigrating) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp, color = palette.primaryBtnFg)
                } else {
                    Text("Migrate vault")
                }
            }
        },
        dismissButton = {
            OutlinedButton(onClick = onDismiss, enabled = !isMigrating, shape = RoundedCornerShape(palette.cornerControl)) {
                Text("Cancel", color = palette.text)
            }
        }
    )
}
