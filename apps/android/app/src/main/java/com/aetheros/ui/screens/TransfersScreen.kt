package com.aetheros.ui.screens

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CleaningServices
import androidx.compose.material.icons.filled.Download
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Refresh
import androidx.compose.material.icons.filled.SwapVert
import androidx.compose.material.icons.filled.Upload
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.hilt.navigation.compose.hiltViewModel
import androidx.lifecycle.ViewModel
import androidx.lifecycle.viewModelScope
import com.aetheros.data.VaultRepository
import com.aetheros.nativebridge.EngineActivitySnapshot
import com.aetheros.nativebridge.EngineJob
import com.aetheros.nativebridge.EngineTransfer
import com.aetheros.ui.components.CloudyCard
import com.aetheros.ui.components.StatusDot
import com.aetheros.ui.theme.LocalAetherPalette
import dagger.hilt.android.lifecycle.HiltViewModel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.launch
import javax.inject.Inject

@HiltViewModel
class ActivityViewModel @Inject constructor(
    private val vaultRepo: VaultRepository
) : ViewModel() {

    val activity: StateFlow<EngineActivitySnapshot> = vaultRepo.activity

    private val _statusMessage = MutableStateFlow<String?>(null)
    val statusMessage: StateFlow<String?> = _statusMessage

    init {
        refresh()
    }

    fun refresh() {
        viewModelScope.launch {
            vaultRepo.refreshAll()
        }
    }

    fun clearMessage() {
        _statusMessage.value = null
    }

    fun drainJobs() {
        viewModelScope.launch {
            val res = vaultRepo.drainJobs()
            res.onSuccess { n ->
                _statusMessage.value = "Completed $n background tasks"
            }.onFailure { err ->
                _statusMessage.value = err.message ?: "Failed to run tasks"
            }
        }
    }

    fun retryFailed() {
        viewModelScope.launch {
            val res = vaultRepo.retryFailedJobs()
            res.onSuccess { n ->
                _statusMessage.value = "Re-queued $n failed tasks"
            }.onFailure { err ->
                _statusMessage.value = err.message ?: "Failed to retry tasks"
            }
        }
    }

    fun runGc() {
        viewModelScope.launch {
            val res = vaultRepo.runGc()
            res.onSuccess {
                _statusMessage.value = "Cleaned up unused temporary space"
            }.onFailure { err ->
                _statusMessage.value = err.message ?: "Cleanup failed"
            }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun TransfersScreen(
    viewModel: ActivityViewModel = hiltViewModel()
) {
    val palette = LocalAetherPalette.current
    val activity by viewModel.activity.collectAsState()
    val statusMessage by viewModel.statusMessage.collectAsState()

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
                text = "Activity",
                style = MaterialTheme.typography.headlineSmall,
                color = palette.text
            )
            IconButton(onClick = { viewModel.refresh() }) {
                Icon(Icons.Default.Refresh, contentDescription = "Refresh", tint = palette.fog)
            }
        }

        CloudyCard(modifier = Modifier.fillMaxWidth()) {
            Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(16.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    StatusDot(color = palette.fog, label = "${activity.jobCounts.queued} queued")
                    StatusDot(color = palette.brass, label = "${activity.jobCounts.running} running")
                    StatusDot(color = palette.accent, label = "${activity.jobCounts.completed} completed")
                    StatusDot(
                        color = if (activity.jobCounts.failed > 0) palette.danger else palette.fog,
                        label = "${activity.jobCounts.failed} failed"
                    )
                }
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    OutlinedButton(
                        onClick = { viewModel.drainJobs() },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.border),
                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 6.dp)
                    ) {
                        Icon(Icons.Default.PlayArrow, contentDescription = null, modifier = Modifier.size(15.dp), tint = palette.text)
                        Spacer(modifier = Modifier.width(4.dp))
                        Text("Run now", color = palette.text, style = MaterialTheme.typography.labelMedium)
                    }
                    OutlinedButton(
                        onClick = { viewModel.retryFailed() },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.border),
                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 6.dp)
                    ) {
                        Text("Retry", color = palette.text, style = MaterialTheme.typography.labelMedium)
                    }
                    OutlinedButton(
                        onClick = { viewModel.runGc() },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(palette.cornerControl),
                        border = BorderStroke(1.dp, palette.border),
                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 6.dp)
                    ) {
                        Icon(Icons.Default.CleaningServices, contentDescription = null, modifier = Modifier.size(15.dp), tint = palette.text)
                        Spacer(modifier = Modifier.width(4.dp))
                        Text("Clean up", color = palette.text, style = MaterialTheme.typography.labelMedium)
                    }
                }
            }
        }

        if (!statusMessage.isNullOrBlank()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Row(
                    modifier = Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(statusMessage ?: "", style = MaterialTheme.typography.bodySmall, color = palette.text)
                    TextButton(onClick = { viewModel.clearMessage() }) {
                        Text("OK", color = palette.accentText)
                    }
                }
            }
        }

        if (activity.transfers.isEmpty() && activity.jobs.isEmpty()) {
            CloudyCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier.fillMaxWidth().padding(32.dp),
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(50.dp)
                            .clip(RoundedCornerShape(palette.cornerControl))
                            .background(palette.accentSoft),
                        contentAlignment = Alignment.Center
                    ) {
                        Icon(Icons.Default.SwapVert, contentDescription = null, tint = palette.accentText)
                    }
                    Text(
                        text = "No recent activity. Encrypted uploads, downloads, and integrity checks appear here.",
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
                items(activity.transfers, key = { it.transferId }) { transfer ->
                    EngineTransferRow(transfer)
                }
                items(activity.jobs, key = { "job-${it.id}" }) { job ->
                    EngineJobRow(job)
                }
            }
        }
    }
}

@Composable
private fun EngineTransferRow(item: EngineTransfer) {
    val palette = LocalAetherPalette.current
    val dotColor = when (item.stage.lowercase()) {
        "complete" -> palette.accent
        "error", "cancelled" -> palette.danger
        else -> palette.brass
    }
    val pct = if (item.totalBytes > 0) ((item.completedBytes * 100) / item.totalBytes).toInt() else 0
    val statusText = when (item.stage.lowercase()) {
        "complete" -> "Completed"
        "error" -> item.error ?: "Failed"
        "cancelled" -> "Cancelled"
        "encrypting" -> "Encrypting"
        "transferring" -> "Transferring, $pct%"
        else -> "Queued"
    }

    CloudyCard(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Box(
                modifier = Modifier
                    .size(38.dp)
                    .clip(RoundedCornerShape(palette.cornerControl))
                    .background(palette.accentSoft),
                contentAlignment = Alignment.Center
            ) {
                Icon(
                    imageVector = if (item.kind == "upload") Icons.Default.Upload else Icons.Default.Download,
                    contentDescription = null,
                    tint = palette.accentText,
                    modifier = Modifier.size(18.dp)
                )
            }
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = item.name,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.text
                )
                StatusDot(color = dotColor, label = statusText)
            }
        }
    }
}

@Composable
private fun EngineJobRow(job: EngineJob) {
    val palette = LocalAetherPalette.current
    val title = when (job.jobType) {
        "delete_shard" -> "Remove unused piece"
        "backup_shard" -> "Replicate piece"
        "scrub_chunk" -> "Check file pieces"
        "gc_sweep" -> "Clean up unused space"
        else -> job.jobType
    }
    val dotColor = when (job.status) {
        "completed" -> palette.accent
        "failed" -> palette.danger
        "running" -> palette.brass
        else -> palette.fog
    }
    val label = if (job.lastError != null && job.status == "failed") {
        "Failed: ${job.lastError}"
    } else {
        job.status.replaceFirstChar { it.uppercase() }
    }

    CloudyCard(modifier = Modifier.fillMaxWidth()) {
        Row(
            modifier = Modifier.fillMaxWidth().padding(14.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                Text(
                    text = title,
                    style = MaterialTheme.typography.bodyMedium,
                    fontWeight = FontWeight.Medium,
                    color = palette.text
                )
                StatusDot(color = dotColor, label = label)
            }
            Text(
                text = "Try ${job.attempts}/${job.maxAttempts}",
                style = MaterialTheme.typography.bodySmall,
                color = palette.fog
            )
        }
    }
}
