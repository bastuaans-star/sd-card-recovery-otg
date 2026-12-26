package com.recovery.sdcard.ui

import android.app.DownloadManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.BitmapFactory
import android.widget.Toast
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Switch
import androidx.compose.material3.Tab
import androidx.compose.material3.TabRow
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import com.recovery.sdcard.data.BackupSessionStatus
import com.recovery.sdcard.data.ExportedMediaRecord
import com.recovery.sdcard.data.FailSafeReportBundle
import com.recovery.sdcard.data.MediaStoreRecoveryExporter
import com.recovery.sdcard.data.SafeBackupSessionInfo
import com.recovery.sdcard.data.StoragePreflightResult
import java.io.File
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import uniffi.recovery_ffi.FfiDiscoveredFile
import uniffi.recovery_ffi.FfiUnsupportedAlert

@Composable
fun RecoveryDashboardScreen(
  state: RecoveryUiState,
  onRefreshUsb: () -> Unit,
  onRequestPermission: () -> Unit,
  onRunPhase1PoC: () -> Unit,
  onStartScan: () -> Unit,
  onStopScan: () -> Unit,
  onSetStrictStop: (Boolean) -> Unit,
  onToggleSelect: (ULong) -> Unit,
  onSelectAll: () -> Unit,
  onOpenPreview: (FfiDiscoveredFile?) -> Unit,
  onExportSingle: (FfiDiscoveredFile) -> Unit,
  onExportSelected: () -> Unit,
  onOpenDirectCardDialog: () -> Unit,
  onDismissDirectCardDialog: () -> Unit,
  onRunDirectWriteOnly: () -> Unit,
  onRunBackupThenWriteCard: (cleanAndRewrite: Boolean) -> Unit,
  onCleanAndRewriteFromBackup: (SafeBackupSessionInfo) -> Unit,
  onExportBackupToGallery: (SafeBackupSessionInfo) -> Unit,
  onDeleteBackupNow: (String) -> Unit,
  onGenerateFailSafeReport: () -> Unit,
  onRunSelfTestSupported: () -> Unit,
  onRunSelfTestFailSafe: () -> Unit,
) {
  var selectedTab by remember { mutableIntStateOf(0) }

  if (state.showDirectCardDialog) {
    DirectCardRecoveryChoiceDialog(
      selectedCount = state.selectedIds.size,
      preflight = state.storagePreflight,
      onDismiss = onDismissDirectCardDialog,
      onOption1DirectWrite = onRunDirectWriteOnly,
      onOption2BackupThenInPlace = { onRunBackupThenWriteCard(false) },
      onOption2BackupThenCleanRewrite = { onRunBackupThenWriteCard(true) },
    )
  }

  state.previewingFile?.let { previewItem ->
    FullPhotoPreviewDialog(
      item = previewItem,
      isSelected = previewItem.id in state.selectedIds,
      isBusy = state.isBusy,
      onDismiss = { onOpenPreview(null) },
      onToggleSelect = { onToggleSelect(previewItem.id) },
      onRecoverNow = { onExportSingle(previewItem) },
    )
  }

  Scaffold(
    topBar = {
      Column(
        modifier = Modifier
          .fillMaxWidth()
          .background(Color(0xFF10141C))
          .padding(horizontal = 16.dp, vertical = 10.dp)
      ) {
        Spacer(modifier = Modifier.height(22.dp))
        Row(
          modifier = Modifier.fillMaxWidth(),
          horizontalArrangement = Arrangement.SpaceBetween,
          verticalAlignment = Alignment.CenterVertically,
        ) {
          Column(modifier = Modifier.weight(1f).padding(end = 8.dp)) {
            Text(
              text = "SD Card Recovery OTG",
              color = Color.White,
              fontSize = 18.sp,
              fontWeight = FontWeight.Bold,
            )
            Text(
              text = "JPG • HIF • ARW • RAF • CR3/CR2 • NEF • DNG • RW2 • ORF • MOV • MP4",
              color = Color(0xFF94A3B8),
              fontSize = 10.sp,
            )
          }
          Box(
            modifier = Modifier
              .clip(RoundedCornerShape(6.dp))
              .background(Color(0xFF064E3B))
              .border(1.dp, Color(0xFF10B981), RoundedCornerShape(6.dp))
              .padding(horizontal = 8.dp, vertical = 4.dp)
          ) {
            Text(
              text = "100% READ-ONLY",
              color = Color(0xFF6EE7B7),
              fontSize = 10.sp,
              fontWeight = FontWeight.Bold,
            )
          }
        }
        Spacer(modifier = Modifier.height(6.dp))
        Text(
          text = state.statusMessage,
          color = Color(0xFFE2E8F0),
          fontSize = 12.sp,
          lineHeight = 16.sp,
        )
      }
    },
    bottomBar = {
      if (state.selectedIds.isNotEmpty() && !state.isExporting) {
        Column(
          modifier = Modifier
            .fillMaxWidth()
            .background(Color(0xFF1E293B))
            .padding(horizontal = 12.dp, vertical = 10.dp),
          verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          Text(
            text = "Selected ${state.selectedIds.size} item(s) — Choose destination:",
            color = Color.White,
            fontWeight = FontWeight.Bold,
            fontSize = 13.sp,
          )
          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            Button(
              onClick = onExportSelected,
              enabled = !state.isBusy,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
              modifier = Modifier.weight(1f),
            ) {
              Text("Save to Phone", fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
            Button(
              onClick = onOpenDirectCardDialog,
              enabled = !state.isBusy && state.usbCandidates.isNotEmpty(),
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFD97706)),
              modifier = Modifier.weight(1.25f),
            ) {
              Text("Restore to SD Card", fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
          }
        }
      }
    },
    containerColor = Color(0xFF0B0F17),
  ) { innerPadding ->
    Column(
      modifier = Modifier
        .fillMaxSize()
        .padding(innerPadding)
    ) {
      TabRow(
        selectedTabIndex = selectedTab,
        containerColor = Color(0xFF161D2A),
        contentColor = Color(0xFF38BDF8),
      ) {
        Tab(
          selected = selectedTab == 0,
          onClick = { selectedTab = 0 },
          text = { Text("1. OTG", fontSize = 12.sp) },
        )
        Tab(
          selected = selectedTab == 1,
          onClick = { selectedTab = 1 },
          text = { Text("2. Scan (${state.discoveredFiles.size})", fontSize = 12.sp) },
        )
        Tab(
          selected = selectedTab == 2,
          onClick = { selectedTab = 2 },
          text = { Text("3. Saved (${state.recoveredRecords.size + state.activeBackups.size})", fontSize = 12.sp) },
        )
      }

      when (selectedTab) {
        0 -> Phase1HardwareScreen(
          state = state,
          onRefreshUsb = onRefreshUsb,
          onRequestPermission = onRequestPermission,
          onRunPhase1PoC = onRunPhase1PoC,
          onGoToScanAndStart = {
            selectedTab = 1
            onStartScan()
          },
          onRunSelfTestSupported = {
            onRunSelfTestSupported()
            selectedTab = 1
          },
          onRunSelfTestFailSafe = {
            onRunSelfTestFailSafe()
            selectedTab = 1
          },
        )
        1 -> LiveScanAndPreviewScreen(
          state = state,
          onStartScan = onStartScan,
          onStopScan = onStopScan,
          onSetStrictStop = onSetStrictStop,
          onToggleSelect = onToggleSelect,
          onSelectAll = onSelectAll,
          onOpenPreview = onOpenPreview,
          onGenerateFailSafeReport = onGenerateFailSafeReport,
          onGoToRecoveredTab = { selectedTab = 2 },
        )
        2 -> RecoveredFilesScreen(
          records = state.recoveredRecords,
          activeBackups = state.activeBackups,
          hasUsbConnected = state.usbCandidates.isNotEmpty(),
          isBusy = state.isBusy,
          onCleanAndRewriteFromBackup = onCleanAndRewriteFromBackup,
          onExportBackupToGallery = onExportBackupToGallery,
          onDeleteBackupNow = onDeleteBackupNow,
          onBackToScan = { selectedTab = 1 },
        )
      }
    }
  }
}

@Composable
private fun Phase1HardwareScreen(
  state: RecoveryUiState,
  onRefreshUsb: () -> Unit,
  onRequestPermission: () -> Unit,
  onRunPhase1PoC: () -> Unit,
  onGoToScanAndStart: () -> Unit,
  onRunSelfTestSupported: () -> Unit,
  onRunSelfTestFailSafe: () -> Unit,
) {
  val candidate = state.usbCandidates.getOrNull(state.selectedCandidateIndex)

  LazyColumn(
    modifier = Modifier.fillMaxSize(),
    contentPadding = PaddingValues(16.dp),
    verticalArrangement = Arrangement.spacedBy(12.dp),
  ) {
    item {
      Card(
        colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
          Text(
            text = "Step 1: Connect USB-C OTG SD Card Reader",
            color = Color.White,
            fontWeight = FontWeight.Bold,
            fontSize = 15.sp,
          )
          if (candidate == null) {
            Text(
              text = "Status: No USB Mass Storage card reader detected.",
              color = Color(0xFFFBBF24),
              fontSize = 13.sp,
            )
          } else {
            Text(
              text = "Device: ${candidate.displayName}",
              color = Color(0xFF38BDF8),
              fontWeight = FontWeight.SemiBold,
            )
            Text(
              text = "USB Host Permission: ${if (candidate.hasPermission) "GRANTED (100% Read-Only)" else "NOT GRANTED"}",
              color = if (candidate.hasPermission) Color(0xFF34D399) else Color(0xFFF87171),
              fontSize = 12.sp,
            )
          }

          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            OutlinedButton(
              onClick = onRefreshUsb,
              enabled = !state.isBusy,
              modifier = Modifier.weight(1f),
            ) {
              Text("Refresh USB", fontSize = 12.sp)
            }
            if (candidate != null && !candidate.hasPermission) {
              Button(
                onClick = onRequestPermission,
                enabled = !state.isBusy,
                modifier = Modifier.weight(1.3f),
              ) {
                Text("Grant USB OTG", fontSize = 12.sp)
              }
            } else {
              OutlinedButton(
                onClick = onRunPhase1PoC,
                enabled = candidate != null && !state.isBusy,
                modifier = Modifier.weight(1.3f),
              ) {
                Text("Test 1000 Sectors", fontSize = 12.sp)
              }
            }
          }

          if (candidate != null && candidate.hasPermission) {
            Button(
              onClick = onGoToScanAndStart,
              enabled = !state.isBusy,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
              modifier = Modifier.fillMaxWidth(),
            ) {
              Text(
                text = "STEP 2: SCAN FULL CARD FOR FILES ->",
                fontWeight = FontWeight.Bold,
              )
            }
          }
        }
      }
    }

    state.pocResult?.let { poc ->
      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
            Text(
              text = "Hardware & Filesystem Diagnostics",
              color = Color.White,
              fontWeight = FontWeight.Bold,
            )
            val capGb = poc.geometry.capacityBytes.toDouble() / (1024.0 * 1024.0 * 1024.0)
            InfoLine("Reader Chip", "${poc.geometry.vendor} ${poc.geometry.product}")
            InfoLine("Card Capacity", "%.2f GB (%d sectors)".format(capGb, poc.geometry.totalSectors))
            InfoLine("OTG Read Speed", "%.1f MB/s (%d ms / 500 KB)".format(poc.readSpeedMBps, poc.elapsedMs))
            InfoLine("Partition Table", poc.bootReport.partitionScheme)
            InfoLine("Filesystem", poc.bootReport.filesystemType)
            InfoLine("Cluster Heap LBA", poc.bootReport.clusterHeapStartLba?.toString() ?: "N/A")
            Text(
              text = poc.bootReport.advisoryMessage,
              color = if (poc.bootReport.likelySdErased) Color(0xFFFBBF24) else Color(0xFF34D399),
              fontSize = 12.sp,
            )
          }
        }
      }

      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF0F172A)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(modifier = Modifier.padding(12.dp)) {
            Text(
              text = "Raw Sector Hex Dump (First 500 KB)",
              color = Color(0xFF38BDF8),
              fontWeight = FontWeight.Bold,
              fontSize = 13.sp,
            )
            Spacer(modifier = Modifier.height(6.dp))
            Box(
              modifier = Modifier
                .fillMaxWidth()
                .horizontalScroll(rememberScrollState())
                .background(Color(0xFF020617), RoundedCornerShape(6.dp))
                .padding(8.dp)
            ) {
              Text(
                text = poc.rawFirstSectorsHex,
                color = Color(0xFFA7F3D0),
                fontFamily = FontFamily.Monospace,
                fontSize = 10.sp,
                lineHeight = 14.sp,
              )
            }
          }
        }
      }
    }

    item {
      Card(
        colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(modifier = Modifier.padding(14.dp)) {
          Text(
            text = "Built-in Demo Self-Test (No physical card required)",
            color = Color(0xFF94A3B8),
            fontSize = 12.sp,
          )
          Spacer(modifier = Modifier.height(8.dp))
          Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(
              onClick = onRunSelfTestSupported,
              enabled = !state.isBusy,
              modifier = Modifier.weight(1f),
            ) {
              Text("Demo Virtual Card", fontSize = 12.sp)
            }
            OutlinedButton(
              onClick = onRunSelfTestFailSafe,
              enabled = !state.isBusy,
              modifier = Modifier.weight(1f),
            ) {
              Text("Demo Fail-Safe", fontSize = 12.sp)
            }
          }
        }
      }
    }
  }
}

@Composable
private fun LiveScanAndPreviewScreen(
  state: RecoveryUiState,
  onStartScan: () -> Unit,
  onStopScan: () -> Unit,
  onSetStrictStop: (Boolean) -> Unit,
  onToggleSelect: (ULong) -> Unit,
  onSelectAll: () -> Unit,
  onOpenPreview: (FfiDiscoveredFile) -> Unit,
  onGenerateFailSafeReport: () -> Unit,
  onGoToRecoveredTab: () -> Unit,
) {
  val hasUsb = state.usbCandidates.isNotEmpty()

  LazyColumn(
    modifier = Modifier.fillMaxSize(),
    contentPadding = PaddingValues(16.dp),
    verticalArrangement = Arrangement.spacedBy(12.dp),
  ) {
    item {
      Card(
        colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(
          modifier = Modifier.padding(14.dp),
          verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
          Text(
            text = "SD Card Scan Progress (100% Read-Only)",
            color = Color.White,
            fontWeight = FontWeight.Bold,
            fontSize = 15.sp,
          )

          Text(
            text = "Scanned: %.1f / %.1f MB (%.0f%%) • Speed: %.1f MB/s".format(
              state.scannedMB,
              state.totalMB,
              state.scanProgressFraction * 100f,
              state.liveSpeedMBps,
            ),
            color = Color(0xFF38BDF8),
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
          )

          LinearProgressIndicator(
            progress = { state.scanProgressFraction },
            modifier = Modifier
              .fillMaxWidth()
              .height(10.dp)
              .clip(RoundedCornerShape(5.dp)),
          )

          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceBetween,
            verticalAlignment = Alignment.CenterVertically,
          ) {
            Column(modifier = Modifier.weight(1f).padding(end = 8.dp)) {
              Text(
                text = "Stop immediately on unknown format (Fail-Safe)",
                color = Color(0xFFE2E8F0),
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
              )
              Text(
                text = if (state.strictStopOnUnknownFormat) {
                  "ON: Halts immediately & saves a 64KB header sample if an unsupported format is found."
                } else {
                  "OFF: Still saves the 64KB header sample, skips unknown files, and keeps scanning."
                },
                color = Color(0xFF94A3B8),
                fontSize = 11.sp,
              )
            }
            Switch(
              checked = state.strictStopOnUnknownFormat,
              onCheckedChange = onSetStrictStop,
              enabled = !state.isScanning && !state.isBusy,
            )
          }

          if (state.isScanning) {
            Button(
              onClick = onStopScan,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFDC2626)),
              modifier = Modifier.fillMaxWidth().height(48.dp),
            ) {
              Text("PAUSE SCAN & KEEP CURRENT RESULTS", fontWeight = FontWeight.Bold)
            }
          } else {
            Button(
              onClick = onStartScan,
              enabled = !state.isBusy && hasUsb,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
              modifier = Modifier.fillMaxWidth().height(48.dp),
            ) {
              Text(
                text = if (hasUsb) {
                  if (state.discoveredFiles.isEmpty()) "START SD CARD OTG SCAN" else "RESCAN SD CARD OTG"
                } else {
                  "CONNECT USB OTG READER IN TAB 1"
                },
                fontWeight = FontWeight.Bold,
                fontSize = 14.sp,
              )
            }
          }
        }
      }
    }

    state.exportProgress?.let { exp ->
      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF064E3B)),
          modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, Color(0xFF10B981), RoundedCornerShape(12.dp)),
        ) {
          Column(
            modifier = Modifier.padding(14.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            Text(
              text = "RECOVERY PROGRESS (${exp.currentFileIndex}/${exp.totalFiles})",
              color = Color(0xFF6EE7B7),
              fontWeight = FontWeight.Bold,
              fontSize = 13.sp,
            )
            Text(
              text = "Processing: ${exp.currentFileName} (%.0f%%)".format(exp.fileFraction * 100f),
              color = Color.White,
              fontSize = 12.sp,
            )
            LinearProgressIndicator(
              progress = { exp.overallFraction },
              color = Color(0xFF34D399),
              trackColor = Color(0xFF022C22),
              modifier = Modifier
                .fillMaxWidth()
                .height(10.dp)
                .clip(RoundedCornerShape(5.dp)),
            )
          }
        }
      }
    }

    state.lastExportSummary?.let { summary ->
      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF064E3B)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
              text = summary,
              color = Color(0xFFD1FAE5),
              fontSize = 12.sp,
            )
            Button(
              onClick = onGoToRecoveredTab,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF10B981)),
              modifier = Modifier.fillMaxWidth(),
            ) {
              Text("VIEW RECOVERED FILES (TAB 3) ->", color = Color.Black, fontWeight = FontWeight.Bold)
            }
          }
        }
      }
    }

    state.cardWriteNoticeBanner?.let { notice ->
      item {
        val bg = if (state.cardWriteNoticeIsError) Color(0xFF450A0A) else Color(0xFF064E3B)
        val border = if (state.cardWriteNoticeIsError) Color(0xFFEF4444) else Color(0xFF10B981)
        Card(
          colors = CardDefaults.cardColors(containerColor = bg),
          modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, border, RoundedCornerShape(12.dp)),
        ) {
          Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            Text(
              text = notice,
              color = Color.White,
              fontSize = 12.sp,
              fontWeight = FontWeight.SemiBold,
              lineHeight = 18.sp,
            )
            if (state.activeBackups.isNotEmpty()) {
              OutlinedButton(
                onClick = onGoToRecoveredTab,
                modifier = Modifier.fillMaxWidth(),
              ) {
                Text("Manage Protected Phone Backup (Tab 3) ->", color = Color(0xFFFDE68A), fontSize = 12.sp)
              }
            }
          }
        }
      }
    }

    state.unsupportedAlert?.let { alert ->
      item {
        FailSafeAlertCard(
          alert = alert,
          reportBundle = state.failSafeReport,
          onGenerateReport = onGenerateFailSafeReport,
        )
      }
    }

    if (state.discoveredFiles.isNotEmpty()) {
      item {
        Row(
          modifier = Modifier.fillMaxWidth(),
          horizontalArrangement = Arrangement.SpaceBetween,
          verticalAlignment = Alignment.CenterVertically,
        ) {
          Column(modifier = Modifier.weight(1f)) {
            Text(
              text = "Found Files (${state.discoveredFiles.size})",
              color = Color.White,
              fontWeight = FontWeight.Bold,
              fontSize = 15.sp,
            )
            Text(
              text = "Tap thumbnail to zoom • Tap corner badge to select",
              color = Color(0xFF94A3B8),
              fontSize = 11.sp,
            )
          }
          OutlinedButton(onClick = onSelectAll) {
            val allSelected = state.selectedIds.size == state.discoveredFiles.size
            Text(if (allSelected) "Deselect All" else "Select All", fontSize = 12.sp)
          }
        }
      }
    } else if (!state.isScanning) {
      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF111827)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Text(
            text = "No files listed yet. Tap the blue 'START SD CARD OTG SCAN' button above to read your card and preview recovered items here.",
            color = Color(0xFF94A3B8),
            fontSize = 13.sp,
            modifier = Modifier.padding(16.dp),
          )
        }
      }
    }

    val rows = state.discoveredFiles.chunked(2)
    items(rows) { pair ->
      Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(10.dp),
      ) {
        for (item in pair) {
          DiscoveredFileCard(
            item = item,
            isSelected = item.id in state.selectedIds,
            onPreviewClick = { onOpenPreview(item) },
            onToggleSelect = { onToggleSelect(item.id) },
            modifier = Modifier.weight(1f),
          )
        }
        if (pair.size == 1) {
          Spacer(modifier = Modifier.weight(1f))
        }
      }
    }
  }
}

@Composable
private fun RecoveredFilesScreen(
  records: List<ExportedMediaRecord>,
  activeBackups: List<SafeBackupSessionInfo>,
  hasUsbConnected: Boolean,
  isBusy: Boolean,
  onCleanAndRewriteFromBackup: (SafeBackupSessionInfo) -> Unit,
  onExportBackupToGallery: (SafeBackupSessionInfo) -> Unit,
  onDeleteBackupNow: (String) -> Unit,
  onBackToScan: () -> Unit,
) {
  val context = LocalContext.current

  LazyColumn(
    modifier = Modifier.fillMaxSize(),
    contentPadding = PaddingValues(16.dp),
    verticalArrangement = Arrangement.spacedBy(12.dp),
  ) {
    if (activeBackups.isNotEmpty()) {
      item {
        Text(
          text = "Protected Phone Backups (${activeBackups.size})",
          color = Color(0xFFFDE68A),
          fontWeight = FontWeight.Bold,
          fontSize = 15.sp,
        )
      }
      items(activeBackups) { backup ->
        SafeBackupSessionCard(
          session = backup,
          hasUsbConnected = hasUsbConnected,
          isBusy = isBusy,
          onCleanAndRewrite = { onCleanAndRewriteFromBackup(backup) },
          onExportToGallery = { onExportBackupToGallery(backup) },
          onDeleteNow = { onDeleteBackupNow(backup.sessionId) },
        )
      }
    }

    item {
      Card(
        colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
          Text(
            text = "Where recovered files are saved",
            color = Color.White,
            fontWeight = FontWeight.Bold,
            fontSize = 15.sp,
          )
          Text(
            text = "• Photos (JPG / HIF / HEIC / DNG): Gallery / Google Photos -> Album 'Recovered_SD' (Pictures/Recovered_SD).\n" +
              "• Videos (MOV / MP4 / AVI / MKV / ...): Gallery -> Movies/Recovered_SD.\n" +
              "• Proprietary RAW (ARW, RAF, CR3, NEF, RW2, ORF): Files -> Download/Recovered_SD.",
            color = Color(0xFFCBD5E1),
            fontSize = 12.sp,
            lineHeight = 18.sp,
          )
          OutlinedButton(
            onClick = { openSystemDownloadsFolder(context) },
            modifier = Modifier.fillMaxWidth(),
          ) {
            Text("Open Phone Downloads / Files App")
          }
        }
      }
    }

    if (records.isEmpty() && activeBackups.isEmpty()) {
      item {
        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF111827)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
            Text(
              text = "No recovered files yet. Scan your card in Tab '2. Scan', select items, and tap 'Save to Phone' or 'Restore to SD Card'.",
              color = Color(0xFF94A3B8),
              fontSize = 13.sp,
            )
            OutlinedButton(onClick = onBackToScan) {
              Text("Back to Tab 2: Scan & Select")
            }
          }
        }
      }
    } else {
      items(records) { rec ->
        RecoveredRecordRow(
          rec = rec,
          onOpenExternal = { openRecoveredFileExternally(context, rec) },
        )
      }
    }
  }
}

@Composable
private fun RecoveredRecordRow(
  rec: ExportedMediaRecord,
  onOpenExternal: () -> Unit,
) {
  val thumbBitmap by produceState<ImageBitmap?>(initialValue = null, key1 = rec.thumbnailPath) {
    value = withContext(Dispatchers.IO) {
      val p = rec.thumbnailPath ?: return@withContext null
      val f = File(p)
      if (!f.exists()) return@withContext null
      BitmapFactory.decodeFile(f.absolutePath)?.asImageBitmap()
    }
  }

  Card(
    colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
    modifier = Modifier.fillMaxWidth(),
  ) {
    Row(
      modifier = Modifier
        .fillMaxWidth()
        .padding(10.dp),
      verticalAlignment = Alignment.CenterVertically,
      horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
      Box(
        modifier = Modifier
          .size(64.dp)
          .clip(RoundedCornerShape(8.dp))
          .background(Color(0xFF0F172A)),
        contentAlignment = Alignment.Center,
      ) {
        if (thumbBitmap != null) {
          Image(
            bitmap = thumbBitmap!!,
            contentDescription = rec.displayName,
            contentScale = ContentScale.Crop,
            modifier = Modifier.fillMaxSize(),
          )
        } else {
          Text(".${rec.formatExt}", color = Color(0xFF38BDF8), fontWeight = FontWeight.Bold, fontSize = 12.sp)
        }
      }

      Column(modifier = Modifier.weight(1f)) {
        Text(
          text = rec.displayName,
          color = Color.White,
          fontWeight = FontWeight.Bold,
          fontSize = 13.sp,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        Text(
          text = formatByteSize(rec.sizeBytes),
          color = Color(0xFF34D399),
          fontSize = 11.sp,
        )
        Text(
          text = rec.humanLocation,
          color = Color(0xFF94A3B8),
          fontSize = 11.sp,
          maxLines = 2,
          overflow = TextOverflow.Ellipsis,
        )
      }

      Button(
        onClick = onOpenExternal,
        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
      ) {
        Text("Open", fontSize = 12.sp)
      }
    }
  }
}

@Composable
private fun FullPhotoPreviewDialog(
  item: FfiDiscoveredFile,
  isSelected: Boolean,
  isBusy: Boolean,
  onDismiss: () -> Unit,
  onToggleSelect: () -> Unit,
  onRecoverNow: () -> Unit,
) {
  val thumbBitmap by produceState<ImageBitmap?>(initialValue = null, key1 = item.thumbnailPath) {
    value = withContext(Dispatchers.IO) {
      val p = item.thumbnailPath ?: return@withContext null
      val f = File(p)
      if (!f.exists()) return@withContext null
      BitmapFactory.decodeFile(f.absolutePath)?.asImageBitmap()
    }
  }

  Dialog(onDismissRequest = onDismiss) {
    Card(
      colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
      shape = RoundedCornerShape(14.dp),
      modifier = Modifier.fillMaxWidth(),
    ) {
      Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
          text = item.originalFilename ?: "LBA_${item.startLba}.${item.formatExt}",
          color = Color.White,
          fontWeight = FontWeight.Bold,
          fontSize = 15.sp,
        )

        Box(
          modifier = Modifier
            .fillMaxWidth()
            .aspectRatio(1.33f)
            .clip(RoundedCornerShape(8.dp))
            .background(Color(0xFF020617)),
          contentAlignment = Alignment.Center,
        ) {
          if (thumbBitmap != null) {
            Image(
              bitmap = thumbBitmap!!,
              contentDescription = "Preview",
              contentScale = ContentScale.Fit,
              modifier = Modifier.fillMaxSize(),
            )
          } else {
            Text(
              text = "No embedded JPEG preview (.${item.formatExt})",
              color = Color(0xFF94A3B8),
              fontSize = 12.sp,
            )
          }
        }

        InfoLine("Format", item.formatDisplay)
        InfoLine("Brand / Model", listOfNotNull(item.cameraBrand, item.cameraModel).joinToString(" • "))
        InfoLine("Sector LBA", "LBA ${item.startLba}")
        InfoLine("File Size", item.sizeBytes?.let { formatByteSize(it.toLong()) } ?: "Calculating EOF")

        Row(
          modifier = Modifier.fillMaxWidth(),
          horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
          OutlinedButton(
            onClick = onToggleSelect,
            modifier = Modifier.weight(1f),
          ) {
            Text(if (isSelected) "Deselect" else "Add to Selection", fontSize = 12.sp)
          }
          Button(
            onClick = onRecoverNow,
            enabled = !isBusy && item.sizeBytes != null,
            colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
            modifier = Modifier.weight(1f),
          ) {
            Text("Save Now", fontSize = 12.sp, fontWeight = FontWeight.Bold)
          }
        }

        OutlinedButton(onClick = onDismiss, modifier = Modifier.fillMaxWidth()) {
          Text("Close Preview")
        }
      }
    }
  }
}

@Composable
private fun FailSafeAlertCard(
  alert: FfiUnsupportedAlert,
  reportBundle: FailSafeReportBundle?,
  onGenerateReport: () -> Unit,
) {
  val context = LocalContext.current

  Card(
    colors = CardDefaults.cardColors(containerColor = Color(0xFF450A0A)),
    modifier = Modifier
      .fillMaxWidth()
      .border(1.dp, Color(0xFFEF4444), RoundedCornerShape(12.dp)),
  ) {
    Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
      Text(
        text = "FAIL-SAFE GUARD: STOPPED ON UNSUPPORTED FORMAT",
        color = Color(0xFFFCA5A5),
        fontWeight = FontWeight.Bold,
        fontSize = 13.sp,
      )
      Text(text = alert.reason, color = Color.White, fontSize = 12.sp)
      InfoLine("Sector LBA", "${alert.lba} (Offset: ${alert.byteOffset})")
      InfoLine("Container Family", alert.containerFamily)
      alert.savedBinPath?.let { bin ->
        Text(
          text = "Saved 64KB header sample: $bin",
          color = Color(0xFFFDE68A),
          fontSize = 11.sp,
          fontFamily = FontFamily.Monospace,
        )
      }

      Spacer(modifier = Modifier.height(4.dp))
      Button(
        onClick = onGenerateReport,
        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFD97706)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Text(
          text = if (reportBundle == null) {
            "GENERATE FIX REPORT (.ZIP + 64KB HEADER)"
          } else {
            "REGENERATE FIX REPORT (.ZIP)"
          },
          color = Color.White,
          fontWeight = FontWeight.Bold,
          fontSize = 12.sp,
        )
      }

      if (reportBundle != null) {
        Column(
          modifier = Modifier
            .fillMaxWidth()
            .background(Color(0xFF270707), RoundedCornerShape(8.dp))
            .padding(10.dp),
          verticalArrangement = Arrangement.spacedBy(6.dp),
        ) {
          Text(
            text = "Diagnostic package saved at:\n${reportBundle.humanLocation}",
            color = Color(0xFF6EE7B7),
            fontSize = 11.sp,
            fontFamily = FontFamily.Monospace,
          )
          Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
          ) {
            Button(
              onClick = { shareFailSafeReportZip(context, reportBundle) },
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
              modifier = Modifier.weight(1f),
            ) {
              Text("Share .ZIP", fontSize = 11.sp, fontWeight = FontWeight.Bold)
            }
            OutlinedButton(
              onClick = { copyReportTextToClipboard(context, reportBundle.summaryText) },
              modifier = Modifier.weight(1f),
            ) {
              Text("Copy Text Report", fontSize = 11.sp, color = Color.White)
            }
          }
        }
      }
    }
  }
}

@Composable
private fun DiscoveredFileCard(
  item: FfiDiscoveredFile,
  isSelected: Boolean,
  onPreviewClick: () -> Unit,
  onToggleSelect: () -> Unit,
  modifier: Modifier = Modifier,
) {
  val borderColor = if (isSelected) Color(0xFF10B981) else Color(0xFF334155)
  val thumbBitmap by produceState<ImageBitmap?>(initialValue = null, key1 = item.thumbnailPath) {
    value = withContext(Dispatchers.IO) {
      val p = item.thumbnailPath ?: return@withContext null
      val f = File(p)
      if (!f.exists()) return@withContext null
      BitmapFactory.decodeFile(f.absolutePath)?.asImageBitmap()
    }
  }

  Card(
    colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
    modifier = modifier
      .border(if (isSelected) 2.dp else 1.dp, borderColor, RoundedCornerShape(10.dp)),
  ) {
    Column {
      Box(
        modifier = Modifier
          .fillMaxWidth()
          .aspectRatio(1.35f)
          .background(Color(0xFF0F172A))
          .clickable(onClick = onPreviewClick),
        contentAlignment = Alignment.Center,
      ) {
        if (thumbBitmap != null) {
          Image(
            bitmap = thumbBitmap!!,
            contentDescription = item.originalFilename ?: item.formatExt,
            contentScale = ContentScale.Crop,
            modifier = Modifier.fillMaxSize(),
          )
        } else {
          Text(
            text = ".${item.formatExt}",
            color = Color(0xFF64748B),
            fontWeight = FontWeight.Bold,
            fontSize = 20.sp,
          )
        }

        Row(
          modifier = Modifier
            .align(Alignment.TopStart)
            .padding(6.dp)
            .background(Color(0xCC020617), RoundedCornerShape(4.dp))
            .padding(horizontal = 6.dp, vertical = 2.dp),
        ) {
          Text(
            text = "${item.formatExt} • ${item.cameraBrand}",
            color = Color(0xFF38BDF8),
            fontSize = 10.sp,
            fontWeight = FontWeight.Bold,
          )
        }

        Box(
          modifier = Modifier
            .align(Alignment.TopEnd)
            .padding(6.dp)
            .clip(RoundedCornerShape(6.dp))
            .background(if (isSelected) Color(0xFF10B981) else Color(0xCC1E293B))
            .border(1.dp, Color.White.copy(alpha = 0.6f), RoundedCornerShape(6.dp))
            .clickable(onClick = onToggleSelect)
            .padding(horizontal = 8.dp, vertical = 4.dp)
        ) {
          Text(
            text = if (isSelected) "✓ SELECTED" else "+ SELECT",
            color = if (isSelected) Color.Black else Color.White,
            fontSize = 10.sp,
            fontWeight = FontWeight.Bold,
          )
        }
      }

      Column(
        modifier = Modifier
          .fillMaxWidth()
          .clickable(onClick = onToggleSelect)
          .padding(8.dp)
      ) {
        Text(
          text = item.originalFilename ?: "LBA_${item.startLba}.${item.formatExt}",
          color = Color.White,
          fontSize = 12.sp,
          fontWeight = FontWeight.SemiBold,
          maxLines = 1,
          overflow = TextOverflow.Ellipsis,
        )
        val sizeText = item.sizeBytes?.let { formatByteSize(it.toLong()) } ?: "Finding EOF..."
        Text(
          text = "$sizeText • Tap image to preview",
          color = Color(0xFF94A3B8),
          fontSize = 10.sp,
        )
      }
    }
  }
}

@Composable
private fun DirectCardRecoveryChoiceDialog(
  selectedCount: Int,
  preflight: StoragePreflightResult?,
  onDismiss: () -> Unit,
  onOption1DirectWrite: () -> Unit,
  onOption2BackupThenInPlace: () -> Unit,
  onOption2BackupThenCleanRewrite: () -> Unit,
) {
  val needBytes = (preflight?.requiredBytes ?: 0L) + (preflight?.safetyMarginBytes ?: 0L)
  val availBytes = preflight?.availableBytes ?: 0L
  val hasEnoughSpace = preflight?.hasEnoughSpace ?: false

  Dialog(onDismissRequest = onDismiss) {
    Card(
      colors = CardDefaults.cardColors(containerColor = Color(0xFF161D2A)),
      shape = RoundedCornerShape(14.dp),
      modifier = Modifier
        .fillMaxWidth()
        .border(1.dp, Color(0xFFD97706), RoundedCornerShape(14.dp)),
    ) {
      Column(modifier = Modifier.padding(16.dp), verticalArrangement = Arrangement.spacedBy(10.dp)) {
        Text(
          text = "Restore Directly to SD Card ($selectedCount file(s))",
          color = Color.White,
          fontWeight = FontWeight.Bold,
          fontSize = 16.sp,
        )

        Box(
          modifier = Modifier
            .fillMaxWidth()
            .background(
              if (hasEnoughSpace) Color(0xFF064E3B) else Color(0xFF450A0A),
              RoundedCornerShape(8.dp),
            )
            .padding(10.dp)
        ) {
          Text(
            text = "Phone storage check (for Option 2):\n" +
              "• Required (incl. 100MB buffer): ${formatByteSize(needBytes)}\n" +
              "• Available on phone: ${formatByteSize(availBytes)} -> " +
              if (hasEnoughSpace) "ENOUGH SPACE ✓" else "NOT ENOUGH SPACE ✗",
            color = if (hasEnoughSpace) Color(0xFFD1FAE5) else Color(0xFFFCA5A5),
            fontSize = 11.sp,
            lineHeight = 16.sp,
          )
        }

        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF1E293B)),
          modifier = Modifier.fillMaxWidth(),
        ) {
          Column(modifier = Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
              text = "Option 1: Direct Write to Card (Fast)",
              color = Color(0xFFFBBF24),
              fontWeight = FontWeight.Bold,
              fontSize = 13.sp,
            )
            Text(
              text = "Rebuilds the RECOVERED (exFAT/FAT32) directory directly on the SD card without creating a phone backup. No fallback if unplugged mid-write.",
              color = Color(0xFFCBD5E1),
              fontSize = 11.sp,
            )
            Button(
              onClick = onOption1DirectWrite,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFFB45309)),
              modifier = Modifier.fillMaxWidth(),
            ) {
              Text("1. WRITE DIRECTLY TO CARD NOW", fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
          }
        }

        Card(
          colors = CardDefaults.cardColors(containerColor = Color(0xFF0F2922)),
          modifier = Modifier
            .fillMaxWidth()
            .border(1.dp, Color(0xFF10B981), RoundedCornerShape(10.dp)),
        ) {
          Column(modifier = Modifier.padding(10.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            Text(
              text = "Option 2: Perfect Backup First -> Write to Card (Recommended)",
              color = Color(0xFF6EE7B7),
              fontWeight = FontWeight.Bold,
              fontSize = 13.sp,
            )
            Text(
              text = "• Creates a bit-exact, SHA-256 verified backup on your phone first.\n" +
                "• If card write fails: Backup is permanently preserved.\n" +
                "• If card write succeeds: Reminds you to verify within 30 minutes while keeping the safety backup on your phone before cleanup.",
              color = Color(0xFFD1FAE5),
              fontSize = 11.sp,
              lineHeight = 15.sp,
            )
            Button(
              onClick = onOption2BackupThenInPlace,
              enabled = hasEnoughSpace,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
              modifier = Modifier.fillMaxWidth(),
            ) {
              Text("2A. Backup -> Write Back In-Place", fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
            Button(
              onClick = onOption2BackupThenCleanRewrite,
              enabled = hasEnoughSpace,
              colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
              modifier = Modifier.fillMaxWidth(),
            ) {
              Text("2B. Backup -> Quick-Clean & Rewrite Card", fontWeight = FontWeight.Bold, fontSize = 12.sp)
            }
          }
        }

        OutlinedButton(onClick = onDismiss, modifier = Modifier.fillMaxWidth()) {
          Text("Cancel", color = Color.White)
        }
      }
    }
  }
}

@Composable
private fun SafeBackupSessionCard(
  session: SafeBackupSessionInfo,
  hasUsbConnected: Boolean,
  isBusy: Boolean,
  onCleanAndRewrite: () -> Unit,
  onExportToGallery: () -> Unit,
  onDeleteNow: () -> Unit,
) {
  val isErrorPreserved = session.status == BackupSessionStatus.PRESERVED_ON_ERROR
  val bg = if (isErrorPreserved) Color(0xFF450A0A) else Color(0xFF172554)
  val border = if (isErrorPreserved) Color(0xFFEF4444) else Color(0xFF38BDF8)

  Card(
    colors = CardDefaults.cardColors(containerColor = bg),
    modifier = Modifier
      .fillMaxWidth()
      .border(1.dp, border, RoundedCornerShape(12.dp)),
  ) {
    Column(modifier = Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
      Text(
        text = if (isErrorPreserved) {
          "PROTECTED BACKUP (KEPT DUE TO CARD WRITE ERROR)"
        } else {
          "VERIFIED BACKUP PROTECTED ON PHONE"
        },
        color = if (isErrorPreserved) Color(0xFFFCA5A5) else Color(0xFF7DD3FC),
        fontWeight = FontWeight.Bold,
        fontSize = 13.sp,
      )
      Text(
        text = "${session.files.size} file(s) (${formatByteSize(session.totalBytes)}) • SHA-256 verified",
        color = Color.White,
        fontSize = 12.sp,
        fontWeight = FontWeight.SemiBold,
      )
      if (isErrorPreserved && !session.errorNote.isNullOrBlank()) {
        Text(
          text = "Previous error: ${session.errorNote}",
          color = Color(0xFFFDE68A),
          fontSize = 11.sp,
        )
      } else if (session.status == BackupSessionStatus.SUCCESS_PENDING_CLEANUP) {
        Text(
          text = "Written into '${session.targetCardFolder ?: "RECOVERED"}' on SD card. Please verify all data within 30 minutes!",
          color = Color(0xFF6EE7B7),
          fontSize = 11.sp,
        )
      }

      Button(
        onClick = onCleanAndRewrite,
        enabled = !isBusy && hasUsbConnected,
        colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF0284C7)),
        modifier = Modifier.fillMaxWidth(),
      ) {
        Text("Quick-Clean Card & Rewrite from This Backup", fontSize = 12.sp, fontWeight = FontWeight.Bold)
      }

      Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
      ) {
        Button(
          onClick = onExportToGallery,
          enabled = !isBusy,
          colors = ButtonDefaults.buttonColors(containerColor = Color(0xFF059669)),
          modifier = Modifier.weight(1.2f),
        ) {
          Text("Export to Gallery", fontSize = 11.sp, fontWeight = FontWeight.Bold)
        }
        OutlinedButton(
          onClick = onDeleteNow,
          enabled = !isBusy,
          modifier = Modifier.weight(0.9f),
        ) {
          Text("Delete Backup", fontSize = 11.sp, color = Color(0xFFFCA5A5))
        }
      }
    }
  }
}

@Composable
private fun InfoLine(label: String, value: String) {
  Row(modifier = Modifier.fillMaxWidth()) {
    Text(
      text = "$label:",
      color = Color(0xFF94A3B8),
      fontSize = 12.sp,
      modifier = Modifier.width(118.dp),
    )
    Text(
      text = value,
      color = Color(0xFFF1F5F9),
      fontSize = 12.sp,
      fontWeight = FontWeight.Medium,
    )
  }
}

private fun formatByteSize(bytes: Long): String {
  val kb = bytes.toDouble() / 1024.0
  return if (kb >= 1024.0) "%.2f MB".format(kb / 1024.0) else "%.0f KB".format(kb)
}

private fun openRecoveredFileExternally(context: Context, rec: ExportedMediaRecord) {
  val uri = rec.contentUri
  if (uri == null) {
    Toast.makeText(context, "Saved at: ${rec.humanLocation}", Toast.LENGTH_LONG).show()
    return
  }
  try {
    val mime = MediaStoreRecoveryExporter.mimeForExtension(rec.formatExt)
    val intent = Intent(Intent.ACTION_VIEW).apply {
      setDataAndType(uri, mime)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(Intent.createChooser(intent, "Open ${rec.displayName}"))
  } catch (_: Exception) {
    Toast.makeText(
      context,
      "No app can open .${rec.formatExt} directly. File saved at: ${rec.humanLocation}",
      Toast.LENGTH_LONG,
    ).show()
  }
}

private fun openSystemDownloadsFolder(context: Context) {
  try {
    context.startActivity(Intent(DownloadManager.ACTION_VIEW_DOWNLOADS))
  } catch (_: Exception) {
    Toast.makeText(
      context,
      "Open Gallery (Album 'Recovered_SD') or Files -> Download/Recovered_SD",
      Toast.LENGTH_LONG,
    ).show()
  }
}

private fun shareFailSafeReportZip(context: Context, bundle: FailSafeReportBundle) {
  val uri = bundle.zipUri
  if (uri == null) {
    Toast.makeText(context, "Report saved at: ${bundle.humanLocation}", Toast.LENGTH_LONG).show()
    return
  }
  try {
    val intent = Intent(Intent.ACTION_SEND).apply {
      type = "application/zip"
      putExtra(Intent.EXTRA_STREAM, uri)
      putExtra(Intent.EXTRA_SUBJECT, bundle.fileName)
      putExtra(Intent.EXTRA_TEXT, bundle.summaryText)
      addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
    }
    context.startActivity(Intent.createChooser(intent, "Share Fail-Safe Report (${bundle.fileName})"))
  } catch (_: Exception) {
    Toast.makeText(context, "Report saved at: ${bundle.humanLocation}", Toast.LENGTH_LONG).show()
  }
}

private fun copyReportTextToClipboard(context: Context, text: String) {
  val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
  cm.setPrimaryClip(ClipData.newPlainText("FailSafeReport", text))
  Toast.makeText(context, "Copied report summary + Hex Dump to clipboard!", Toast.LENGTH_SHORT).show()
}
