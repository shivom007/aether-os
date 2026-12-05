package com.aetheros.ui.components

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import com.aetheros.nativebridge.EngineProvider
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
    onConfirm: (String) -> Unit,
    onCancel: () -> Unit
) {
    val palette = LocalAetherPalette.current
    var passphrase by remember { mutableStateOf("") }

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
            Button(
                onClick = { onConfirm(passphrase) },
                enabled = !isLoading && passphrase.isNotEmpty(),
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
                    Text("Unlock")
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
