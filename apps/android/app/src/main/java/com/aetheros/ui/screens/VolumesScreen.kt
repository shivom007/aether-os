package com.aetheros.ui.screens

import android.content.Intent
import android.provider.DocumentsContract
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.DeleteOutline
import androidx.compose.material.icons.filled.Eject
import androidx.compose.material.icons.filled.Folder
import androidx.compose.material.icons.filled.FolderOpen
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Key
import androidx.compose.material.icons.filled.Lock
import androidx.compose.material.icons.filled.LockOpen
import androidx.compose.material.icons.filled.MoreVert
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Storage
import androidx.compose.material.icons.filled.SwapHoriz
import androidx.compose.material.icons.filled.VerifiedUser
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.navigation.NavController
import com.aetheros.nativebridge.BiometricAuthHelper
import com.aetheros.nativebridge.EngineProvider
import com.aetheros.nativebridge.EngineVolume
import com.aetheros.provider.AetherDocumentsProvider
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.ConfirmDeleteDialog
import com.aetheros.ui.components.CreateVaultDialog
import com.aetheros.ui.components.MigrateStorageDialog
import com.aetheros.ui.components.PassphrasePrompt
import com.aetheros.ui.components.RecoveryKitDialog
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.components.VaultHealthDialog
import com.aetheros.ui.theme.LocalAetherPalette

@Composable
fun VolumesScreen(
    navController: NavController,
    viewModel: VolumesViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val context = LocalContext.current
    val vaults by viewModel.vaults.collectAsState()
    val providers by viewModel.providers.collectAsState()
    val mountedVolumeIds by viewModel.mountedVolumeIds.collectAsState()
    val isBusy by viewModel.isBusy.collectAsState()
    val dialogError by viewModel.dialogError.collectAsState()
    val statusBanner by viewModel.statusBanner.collectAsState()
    val generatedRecoveryKit by viewModel.generatedRecoveryKit.collectAsState()
    val vaultHealthTarget by viewModel.vaultHealthTarget.collectAsState()

    var searchQuery by remember { mutableStateOf("") }
    var showCreateDialog by remember { mutableStateOf(false) }
    var unlockTarget by remember { mutableStateOf<EngineVolume?>(null) }
    var unlockTargetHasKit by remember { mutableStateOf(false) }
    var migrateTarget by remember { mutableStateOf<EngineVolume?>(null) }
    var deleteTarget by remember { mutableStateOf<EngineVolume?>(null) }

    LaunchedEffect(unlockTarget?.id) {
        unlockTargetHasKit = unlockTarget?.let { viewModel.hasRecoveryKit(it.id) } ?: false
    }

    val filtered = remember(vaults, searchQuery) {
        val q = searchQuery.trim().lowercase()
        if (q.isEmpty()) vaults else vaults.filter { it.name.lowercase().contains(q) }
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
        val hasBio = remember(target.id) { viewModel.hasBiometricKey(target.id) }
        PassphrasePrompt(
            title = "Unlock \"${target.name}\"",
            message = "Enter your passphrase or recover using a saved recovery key.",
            isLoading = isBusy,
            errorMessage = dialogError,
            hasBiometricKey = hasBio,
            hasRecoveryKit = unlockTargetHasKit,
            onBiometricUnlock = {
                viewModel.createBiometricUnwrapCipher().onSuccess { cipher ->
                    BiometricAuthHelper.authenticateWithCipher(
                        context = context,
                        title = "Unlock \"${target.name}\"",
                        subtitle = "Confirm Class 3 biometrics to unwrap vault key",
                        cipher = cipher,
                        onSuccess = { authedCipher ->
                            viewModel.unlockBiometrically(target.id, authedCipher) {
                                unlockTarget = null
                                navController.navigate("browser/${target.id}")
                            }
                        },
                        onError = { msg -> viewModel.reportDialogError(msg) }
                    )
                }.onFailure { err ->
                    viewModel.reportDialogError(err.message ?: "Biometric key unavailable")
                }
            },
            onRecoverWithKey = { recoveryKey ->
                viewModel.recoverWithKey(target.id, recoveryKey) {
                    unlockTarget = null
                    navController.navigate("browser/${target.id}")
                }
            },
            onConfirmWithRemember = { pass, rememberBio ->
                viewModel.unlockVault(target.id, pass, rememberBio) {
                    unlockTarget = null
                    navController.navigate("browser/${target.id}")
                }
            },
            onConfirm = { pass ->
                viewModel.unlockVault(target.id, pass, false) {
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

    generatedRecoveryKit?.let { kit ->
        RecoveryKitDialog(
            volumeName = kit.volumeName,
            recoveryKey = kit.recoveryKey,
            onDismiss = { viewModel.dismissRecoveryKit() }
        )
    }

    vaultHealthTarget?.let { (vault, health) ->
        VaultHealthDialog(
            vault = vault,
            providers = providers,
            health = health,
            onRepair = {
                viewModel.dismissVaultHealth()
                viewModel.checkPieces(vault.id)
            },
            onDismiss = { viewModel.dismissVaultHealth() }
        )
    }

    migrateTarget?.let { vault ->
        MigrateStorageDialog(
            vault = vault,
            providers = providers,
            isMigrating = isBusy,
            errorMessage = dialogError,
            onMigrate = { kind, pid, k, m ->
                viewModel.migrateStorage(vault.id, kind, pid, k, m) {
                    migrateTarget = null
                }
            },
            onDismiss = {
                viewModel.clearDialogError()
                migrateTarget = null
            }
        )
    }

    deleteTarget?.let { target ->
        ConfirmDeleteDialog(
            title = "Delete vault?",
            message = "Delete \"${target.name}\"? The vault must be empty before it can be removed.",
            confirmLabel = "Delete vault",
            onConfirm = {
                viewModel.deleteVault(target.id)
                deleteTarget = null
            },
            onDismiss = { deleteTarget = null }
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
                text = "Vaults",
                style = MaterialTheme.typography.headlineSmall,
                color = palette.text
            )
            Button(
                onClick = {
                    viewModel.clearDialogError()
                    showCreateDialog = true
                },
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(
                    containerColor = palette.primaryBtnBg,
                    contentColor = palette.primaryBtnFg
                )
            ) {
                Icon(Icons.Default.Add, contentDescription = null, modifier = Modifier.size(16.dp))
                Spacer(modifier = Modifier.width(6.dp))
                Text("Create vault")
            }
        }

        OutlinedTextField(
            value = searchQuery,
            onValueChange = { searchQuery = it },
            placeholder = { Text("Search vaults...") },
            leadingIcon = { Icon(Icons.Default.Search, contentDescription = null, tint = palette.fog) },
            singleLine = true,
            shape = RoundedCornerShape(palette.cornerControl),
            modifier = Modifier.fillMaxWidth()
        )

        if (!statusBanner.isNullOrBlank()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 10.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(statusBanner ?: "", style = MaterialTheme.typography.bodySmall, color = palette.text, modifier = Modifier.weight(1f))
                    TextButton(onClick = { viewModel.clearBanner() }) {
                        Text("Dismiss", color = palette.accentText)
                    }
                }
            }
        }

        if (vaults.isEmpty()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(28.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(54.dp)
                            .clip(RoundedCornerShape(palette.cornerControl))
                            .background(palette.accentSoft),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(Icons.Default.Folder, contentDescription = null, tint = palette.accentText, modifier = Modifier.size(28.dp))
                    }
                    Text(
                        text = "No vaults yet. Create a vault or pair your Desktop over Tailscale.",
                        style = MaterialTheme.typography.bodyMedium,
                        color = palette.fog
                    )
                    Button(
                        onClick = { showCreateDialog = true },
                        shape = RoundedCornerShape(palette.cornerControl),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = palette.primaryBtnBg,
                            contentColor = palette.primaryBtnFg
                        )
                    ) {
                        Text("Create vault")
                    }
                }
            }
        } else {
            LazyColumn(
                modifier = Modifier.fillMaxSize(),
                verticalArrangement = Arrangement.spacedBy(10.dp),
                contentPadding = PaddingValues(bottom = 16.dp)
            ) {
                items(filtered, key = { it.id }) { vault ->
                    val isMounted = vault.unlocked && mountedVolumeIds.contains(vault.id)
                    val targetProvider = vault.targetProviderId?.let { pid ->
                        providers.firstOrNull { it.id == pid }
                    }
                    VaultCard(
                        vault = vault,
                        targetProvider = targetProvider,
                        isMounted = isMounted,
                        onOpen = { navController.navigate("browser/${vault.id}") },
                        onUnlock = {
                            viewModel.clearDialogError()
                            unlockTarget = vault
                        },
                        onLock = { viewModel.lockVault(vault.id) },
                        onToggleMount = { viewModel.toggleVaultMount(vault) },
                        onOpenInFiles = {
                            val rootUri = DocumentsContract.buildRootUri(
                                AetherDocumentsProvider.AUTHORITY,
                                vault.id
                            )
                            val rootIntent = Intent(Intent.ACTION_VIEW).apply {
                                setDataAndType(rootUri, "vnd.android.document/root")
                                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            }
                            runCatching { context.startActivity(rootIntent) }
                                .onFailure {
                                    val fallback = Intent(Intent.ACTION_VIEW, rootUri)
                                    runCatching { context.startActivity(fallback) }
                                }
                        },
                        onGenerateRecoveryKit = { viewModel.generateRecoveryKit(vault.id) },
                        onInspectHealth = { viewModel.inspectVaultHealth(vault) },
                        onMigrateStorage = {
                            viewModel.clearDialogError()
                            migrateTarget = vault
                        },
                        onCheckPieces = { viewModel.checkPieces(vault.id) },
                        onDelete = { deleteTarget = vault }
                    )
                }
            }
        }
    }
}

@Composable
private fun VaultCard(
    vault: EngineVolume,
    targetProvider: EngineProvider?,
    isMounted: Boolean,
    onOpen: () -> Unit,
    onUnlock: () -> Unit,
    onLock: () -> Unit,
    onToggleMount: () -> Unit,
    onOpenInFiles: () -> Unit,
    onGenerateRecoveryKit: () -> Unit,
    onInspectHealth: () -> Unit,
    onMigrateStorage: () -> Unit,
    onCheckPieces: () -> Unit,
    onDelete: () -> Unit
) {
    val palette = LocalAetherPalette.current
    var menuOpen by remember { mutableStateOf(false) }

    CloudyCard(
        modifier = Modifier.fillMaxWidth(),
        onClick = { if (vault.unlocked) onOpen() else onUnlock() }
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(44.dp)
                    .clip(RoundedCornerShape(palette.cornerControl))
                    .background(if (vault.unlocked) palette.accentSoft else palette.surfaceWell),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = if (vault.unlocked) Icons.Default.LockOpen else Icons.Default.Lock,
                    contentDescription = null,
                    tint = if (vault.unlocked) palette.accentText else palette.fog
                )
            }

            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(3.dp)) {
                Text(
                    text = vault.name,
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = palette.text
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        text = vault.kindLabel,
                        style = MaterialTheme.typography.bodySmall,
                        color = palette.fog
                    )
                    StatusDot(
                        color = if (vault.unlocked) palette.accent else palette.fog,
                        label = if (vault.unlocked) "Unlocked" else "Locked"
                    )
                    if (isMounted) {
                        Text(
                            text = "Mounted",
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.accentText
                        )
                    }
                }
                if (vault.kind == "single_cloud") {
                    val providerLine = when {
                        targetProvider != null -> "${targetProvider.displayName} (${targetProvider.kindLabel})"
                        vault.targetProviderId != null -> "Provider #${vault.targetProviderId} (missing)"
                        else -> null
                    }
                    if (!providerLine.isNullOrBlank()) {
                        Text(
                            text = providerLine,
                            style = MaterialTheme.typography.labelSmall,
                            color = palette.fog
                        )
                    }
                }
            }

            Button(
                onClick = if (vault.unlocked) onOpen else onUnlock,
                shape = RoundedCornerShape(palette.cornerControl),
                colors = ButtonDefaults.buttonColors(
                    containerColor = palette.primaryBtnBg,
                    contentColor = palette.primaryBtnFg
                ),
                contentPadding = PaddingValues(horizontal = 14.dp, vertical = 8.dp)
            ) {
                Text(if (vault.unlocked) "Open" else "Unlock")
            }

            Box {
                IconButton(onClick = { menuOpen = true }) {
                    Icon(Icons.Default.MoreVert, contentDescription = "More actions", tint = palette.fog)
                }
                DropdownMenu(
                    expanded = menuOpen,
                    onDismissRequest = { menuOpen = false }
                ) {
                    if (vault.unlocked) {
                        DropdownMenuItem(
                            text = { Text(if (isMounted) "Unmount from Files" else "Mount in Files") },
                            leadingIcon = {
                                Icon(
                                    imageVector = if (isMounted) Icons.Default.Eject else Icons.Default.Storage,
                                    contentDescription = null
                                )
                            },
                            onClick = {
                                menuOpen = false
                                onToggleMount()
                            }
                        )
                        if (isMounted) {
                            DropdownMenuItem(
                                text = { Text("Open in Files") },
                                leadingIcon = { Icon(Icons.Default.FolderOpen, contentDescription = null) },
                                onClick = {
                                    menuOpen = false
                                    onOpenInFiles()
                                }
                            )
                        }
                        DropdownMenuItem(
                            text = { Text("Lock") },
                            leadingIcon = { Icon(Icons.Default.Lock, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onLock()
                            }
                        )
                        DropdownMenuItem(
                            text = { Text("Recovery kit") },
                            leadingIcon = { Icon(Icons.Default.Key, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onGenerateRecoveryKit()
                            }
                        )
                        DropdownMenuItem(
                            text = { Text("Migrate storage") },
                            leadingIcon = { Icon(Icons.Default.SwapHoriz, contentDescription = null) },
                            onClick = {
                                menuOpen = false
                                onMigrateStorage()
                            }
                        )
                    }
                    DropdownMenuItem(
                        text = { Text("Vault details") },
                        leadingIcon = { Icon(Icons.Default.Info, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onInspectHealth()
                        }
                    )
                    DropdownMenuItem(
                        text = { Text("Check pieces") },
                        leadingIcon = { Icon(Icons.Default.VerifiedUser, contentDescription = null) },
                        onClick = {
                            menuOpen = false
                            onCheckPieces()
                        }
                    )
                    DropdownMenuItem(
                        text = { Text("Delete", color = palette.danger) },
                        leadingIcon = { Icon(Icons.Default.DeleteOutline, contentDescription = null, tint = palette.danger) },
                        onClick = {
                            menuOpen = false
                            onDelete()
                        }
                    )
                }
            }
        }
    }
}
