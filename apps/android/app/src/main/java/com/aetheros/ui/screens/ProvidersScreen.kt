package com.aetheros.ui.screens

import android.content.Intent
import android.net.Uri
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.Cloud
import androidx.compose.material.icons.filled.Computer
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.OAuthAvailability
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.ConfirmDeleteDialog
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.theme.LocalAetherPalette

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun ProvidersScreen(
    viewModel: ProvidersViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current
    val providers by viewModel.providers.collectAsState()
    val oauthStatus by viewModel.oauthStatus.collectAsState()
    val oauthAvailability by viewModel.oauthAvailability.collectAsState()
    val isBusy by viewModel.isBusy.collectAsState()
    val message by viewModel.message.collectAsState()

    var showAddDialog by remember { mutableStateOf(false) }
    var unlinkTarget by remember { mutableStateOf<EngineProvider?>(null) }

    if (showAddDialog) {
        AddProviderDialog(
            oauthAvailability = oauthAvailability,
            onLinkLocal = { name, path ->
                showAddDialog = false
                viewModel.linkLocal(name, path)
            },
            onLinkS3 = { name, kind, ep, region, bucket, ak, sk, allowHttp ->
                showAddDialog = false
                viewModel.linkS3(name, kind, ep, region, bucket, ak, sk, allowHttp)
            },
            onStartOAuth = { kind, cid, csec ->
                showAddDialog = false
                viewModel.startOAuth(kind, cid, csec) { url ->
                    val intent = Intent(Intent.ACTION_VIEW, Uri.parse(url))
                    context.startActivity(intent)
                }
            },
            onDismiss = { showAddDialog = false }
        )
    }

    unlinkTarget?.let { target ->
        ConfirmDeleteDialog(
            title = "Unlink provider?",
            message = "Unlink \"${target.displayName}\"? Its local vault entries will be removed from this device without deleting stored files on the provider.",
            confirmLabel = "Unlink",
            onConfirm = {
                viewModel.unlinkProvider(target.id)
                unlinkTarget = null
            },
            onDismiss = { unlinkTarget = null }
        )
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(palette.canvas)
            .padding(horizontal = 16.dp, vertical = 12.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(
                text = "Providers",
                style = MaterialTheme.typography.headlineSmall,
                color = palette.text
            )
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedButton(
                    onClick = { viewModel.probeHealth() },
                    enabled = !isBusy,
                    shape = RoundedCornerShape(palette.cornerControl),
                    border = BorderStroke(1.dp, palette.border),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp)
                ) {
                    Icon(Icons.Default.Refresh, contentDescription = null, modifier = Modifier.size(16.dp), tint = palette.text)
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Check health", color = palette.text)
                }
                Button(
                    onClick = { showAddDialog = true },
                    shape = RoundedCornerShape(palette.cornerControl),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = palette.primaryBtnBg,
                        contentColor = palette.primaryBtnFg
                    ),
                    contentPadding = PaddingValues(horizontal = 12.dp, vertical = 8.dp)
                ) {
                    Icon(Icons.Default.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(4.dp))
                    Text("Add")
                }
            }
        }

        if (oauthStatus.state == "pending") {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.padding(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    CircularProgressIndicator(modifier = Modifier.size(18.dp), strokeWidth = 2.dp, color = palette.accent)
                    Text(oauthStatus.message, style = MaterialTheme.typography.bodySmall, color = palette.text)
                }
            }
        }

        if (!message.isNullOrBlank()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(message ?: "", style = MaterialTheme.typography.bodySmall, color = palette.text, modifier = Modifier.weight(1f))
                    TextButton(onClick = { viewModel.clearMessage() }) {
                        Text("Dismiss", color = palette.accentText)
                    }
                }
            }
        }

        if (providers.isEmpty()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(28.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        text = "No storage providers linked yet. Add Google Drive, Dropbox, S3/R2/B2, or pair your Desktop in Settings.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.fog
                    )
                }
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
                contentPadding = PaddingValues(bottom = 16.dp)
            ) {
                items(providers, key = { it.id }) { prov ->
                    val statusLower = prov.status.lowercase()
                    val statusColor = when (statusLower) {
                        "healthy" -> palette.accent
                        "degraded" -> palette.brass
                        "unhealthy" -> palette.danger
                        else -> palette.fog
                    }
                    val statusLabel = buildString {
                        append(statusLower.replaceFirstChar { it.uppercase() })
                        prov.latencyMs?.let { append(", $it ms") }
                    }
                    val icon = when (prov.kind.lowercase()) {
                        "local" -> Icons.Default.Folder
                        "peer" -> Icons.Default.Computer
                        else -> Icons.Default.Cloud
                    }

                    CloudyCard(modifier = Modifier.fillMaxWidth()) {
                        Row(
                            modifier = Modifier.fillMaxWidth().padding(14.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(12.dp)
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(42.dp)
                                    .clip(RoundedCornerShape(palette.cornerControl))
                                    .background(palette.accentSoft),
                                contentAlignment = Alignment.Center
                            ) {
                                Icon(icon, contentDescription = null, tint = palette.accentText)
                            }
                            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                                Text(
                                    text = prov.displayName,
                                    style = MaterialTheme.typography.titleMedium,
                                    fontWeight = FontWeight.SemiBold,
                                    color = palette.text
                                )
                                Text(
                                    text = prov.kindLabel,
                                    style = MaterialTheme.typography.bodySmall,
                                    color = palette.fog
                                )
                                StatusDot(color = statusColor, label = statusLabel)
                            }
                            IconButton(onClick = { unlinkTarget = prov }) {
                                Icon(Icons.Default.DeleteOutline, contentDescription = "Unlink", tint = palette.danger)
                            }
                        }
                    }
                }
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun AddProviderDialog(
    oauthAvailability: OAuthAvailability,
    onLinkLocal: (displayName: String, rootPath: String) -> Unit,
    onLinkS3: (displayName: String, kind: String, endpoint: String, region: String, bucket: String, ak: String, sk: String, allowHttp: Boolean) -> Unit,
    onStartOAuth: (kind: String, clientId: String, clientSecret: String) -> Unit,
    onDismiss: () -> Unit
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current
    var selectedType by remember { mutableStateOf("gdrive") }

    var useCustomOAuth by remember { mutableStateOf(false) }
    var clientId by remember { mutableStateOf("") }
    var clientSecret by remember { mutableStateOf("") }

    var s3Flavor by remember { mutableStateOf("s3") }
    var s3Name by remember { mutableStateOf("Cloud bucket") }
    var s3Endpoint by remember { mutableStateOf("") }
    var s3Region by remember { mutableStateOf("us-east-1") }
    var s3Bucket by remember { mutableStateOf("") }
    var s3Ak by remember { mutableStateOf("") }
    var s3Sk by remember { mutableStateOf("") }
    var s3AllowHttp by remember { mutableStateOf(false) }

    var localName by remember { mutableStateOf("Phone folder") }
    var localPath by remember { mutableStateOf(java.io.File(context.filesDir, "extra_vault").absolutePath) }
    val hasBuiltinOAuth = when (selectedType) {
        "gdrive" -> oauthAvailability.googleDrive
        "dropbox" -> oauthAvailability.dropbox
        else -> false
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = palette.surface,
        shape = RoundedCornerShape(palette.cornerCard),
        title = { Text("Add storage provider", style = MaterialTheme.typography.titleLarge, color = palette.text) },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    listOf(
                        "gdrive" to "Google Drive",
                        "dropbox" to "Dropbox",
                        "s3" to "S3 / R2 / B2",
                        "local" to "On-device folder"
                    ).forEach { (key, label) ->
                        val active = selectedType == key
                        Surface(
                            onClick = { selectedType = key },
                            shape = RoundedCornerShape(palette.cornerControl),
                            color = if (active) palette.accentSoft else palette.surfaceWell,
                            border = BorderStroke(1.dp, if (active) palette.accent else palette.border)
                        ) {
                            Text(
                                text = label,
                                style = MaterialTheme.typography.labelMedium,
                                color = if (active) palette.accentText else palette.text,
                                modifier = Modifier.padding(horizontal = 10.dp, vertical = 7.dp)
                            )
                        }
                    }
                }

                when (selectedType) {
                    "gdrive", "dropbox" -> {
                        if (hasBuiltinOAuth) {
                            Text(
                                "Sign in directly in your browser — no Client ID or secret needed.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.text
                            )
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Checkbox(checked = useCustomOAuth, onCheckedChange = { useCustomOAuth = it })
                                Text("Use custom OAuth app (advanced)", style = MaterialTheme.typography.bodySmall, color = palette.fog)
                            }
                        } else {
                            Text(
                                "No built-in OAuth app configured yet. Enter a custom Client ID or pair with Desktop in Settings to copy your session automatically.",
                                style = MaterialTheme.typography.bodySmall,
                                color = palette.fog
                            )
                        }
                        if (!hasBuiltinOAuth || useCustomOAuth) {
                            OutlinedTextField(
                                value = clientId,
                                onValueChange = { clientId = it },
                                label = { Text("OAuth Client ID") },
                                singleLine = true,
                                shape = RoundedCornerShape(palette.cornerControl),
                                modifier = Modifier.fillMaxWidth()
                            )
                            OutlinedTextField(
                                value = clientSecret,
                                onValueChange = { clientSecret = it },
                                label = { Text("Client Secret (if required)") },
                                singleLine = true,
                                visualTransformation = PasswordVisualTransformation(),
                                shape = RoundedCornerShape(palette.cornerControl),
                                modifier = Modifier.fillMaxWidth()
                            )
                        }
                    }
                    "s3" -> {
                        Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                            listOf("s3" to "S3", "r2" to "R2", "b2" to "B2").forEach { (k, lbl) ->
                                FilterChip(
                                    selected = s3Flavor == k,
                                    onClick = { s3Flavor = k },
                                    label = { Text(lbl) }
                                )
                            }
                        }
                        OutlinedTextField(value = s3Name, onValueChange = { s3Name = it }, label = { Text("Display name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = s3Endpoint, onValueChange = { s3Endpoint = it }, label = { Text("Endpoint URL (optional)") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = s3Region, onValueChange = { s3Region = it }, label = { Text("Region") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = s3Bucket, onValueChange = { s3Bucket = it }, label = { Text("Bucket") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = s3Ak, onValueChange = { s3Ak = it }, label = { Text("Access Key") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = s3Sk, onValueChange = { s3Sk = it }, label = { Text("Secret Key") }, singleLine = true, visualTransformation = PasswordVisualTransformation(), modifier = Modifier.fillMaxWidth())
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Checkbox(checked = s3AllowHttp, onCheckedChange = { s3AllowHttp = it })
                            Text("Allow plain HTTP", style = MaterialTheme.typography.bodySmall, color = palette.text)
                        }
                    }
                    else -> {
                        OutlinedTextField(value = localName, onValueChange = { localName = it }, label = { Text("Display name") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                        OutlinedTextField(value = localPath, onValueChange = { localPath = it }, label = { Text("Directory path") }, singleLine = true, modifier = Modifier.fillMaxWidth())
                    }
                }
            }
        },
        confirmButton = {
            Button(
                onClick = {
                    when (selectedType) {
                        "gdrive", "dropbox" -> {
                            val canStartAuto = hasBuiltinOAuth && !useCustomOAuth
                            if (canStartAuto) {
                                onStartOAuth(selectedType, "", "")
                            } else if (clientId.isNotBlank()) {
                                onStartOAuth(selectedType, clientId, clientSecret)
                            }
                        }
                        "s3" -> if (s3Bucket.isNotBlank() && s3Ak.isNotBlank() && s3Sk.isNotBlank()) {
                            onLinkS3(s3Name, s3Flavor, s3Endpoint, s3Region, s3Bucket, s3Ak, s3Sk, s3AllowHttp)
                        }
                        else -> if (localName.isNotBlank() && localPath.isNotBlank()) onLinkLocal(localName, localPath)
                    }
                },
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(containerColor = palette.primaryBtnBg, contentColor = palette.primaryBtnFg)
            ) {
                Text(if (selectedType == "gdrive" || selectedType == "dropbox") "Authorize in browser" else "Link provider")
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
