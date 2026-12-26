package com.recovery.sdcard.ui

import android.app.Application
import android.content.Context
import android.hardware.usb.UsbManager
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.recovery.sdcard.bridge.NativeZeroCopyBridge
import com.recovery.sdcard.data.BackupSessionStatus
import com.recovery.sdcard.data.ExportedMediaRecord
import com.recovery.sdcard.data.FailSafeReportBundle
import com.recovery.sdcard.data.FailSafeReportExporter
import com.recovery.sdcard.data.MediaStoreRecoveryExporter
import com.recovery.sdcard.data.SafeBackupManager
import com.recovery.sdcard.data.SafeBackupSessionInfo
import com.recovery.sdcard.data.StoragePreflightResult
import com.recovery.sdcard.usb.MassStorageCandidate
import com.recovery.sdcard.usb.ScsiDriveGeometry
import com.recovery.sdcard.usb.ScsiReadOnlyBlockDevice
import com.recovery.sdcard.usb.ScsiWritableBlockDevice
import com.recovery.sdcard.usb.UsbMassStorageDiscovery
import java.io.File
import java.nio.ByteBuffer
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import uniffi.recovery_ffi.FfiBootReport
import uniffi.recovery_ffi.FfiDirectWritePlanner
import uniffi.recovery_ffi.FfiDiscoveredFile
import uniffi.recovery_ffi.FfiOccupiedRange
import uniffi.recovery_ffi.FfiRecoveryFileTarget
import uniffi.recovery_ffi.FfiScanSession
import uniffi.recovery_ffi.FfiStepResult
import uniffi.recovery_ffi.FfiUnsupportedAlert
import uniffi.recovery_ffi.ffiInspectBootWindow

data class PoC1000SectorResult(
  val geometry: ScsiDriveGeometry,
  val elapsedMs: Long,
  val readSpeedMBps: Double,
  val bootReport: FfiBootReport,
  val rawFirstSectorsHex: String,
)

data class ActiveExportProgress(
  val currentFileIndex: Int,
  val totalFiles: Int,
  val currentFileName: String,
  val fileFraction: Float,
  val overallFraction: Float,
)

data class RecoveryUiState(
  val usbCandidates: List<MassStorageCandidate> = emptyList(),
  val selectedCandidateIndex: Int = 0,
  val statusMessage: String = "Plug in your USB-C OTG SD card reader to begin (100% Read-Only lock enabled).",
  val isBusy: Boolean = false,
  val isScanning: Boolean = false,
  val isExporting: Boolean = false,
  val strictStopOnUnknownFormat: Boolean = true,
  val pocResult: PoC1000SectorResult? = null,
  val scanProgressFraction: Float = 0f,
  val scannedMB: Double = 0.0,
  val totalMB: Double = 0.0,
  val liveSpeedMBps: Double = 0.0,
  val discoveredFiles: List<FfiDiscoveredFile> = emptyList(),
  val selectedIds: Set<ULong> = emptySet(),
  val previewingFile: FfiDiscoveredFile? = null,
  val exportProgress: ActiveExportProgress? = null,
  val recoveredRecords: List<ExportedMediaRecord> = emptyList(),
  val unsupportedAlert: FfiUnsupportedAlert? = null,
  val failSafeReport: FailSafeReportBundle? = null,
  val lastExportSummary: String? = null,
  val showDirectCardDialog: Boolean = false,
  val storagePreflight: StoragePreflightResult? = null,
  val cardWriteNoticeBanner: String? = null,
  val cardWriteNoticeIsError: Boolean = false,
  val activeBackups: List<SafeBackupSessionInfo> = emptyList(),
)

class RecoveryViewModel(application: Application) : AndroidViewModel(application) {
  private val usbManager = application.getSystemService(Context.USB_SERVICE) as UsbManager

  private val _uiState = MutableStateFlow(RecoveryUiState())
  val uiState: StateFlow<RecoveryUiState> = _uiState.asStateFlow()

  private var scanJob: Job? = null

  init {
    refreshUsbDevices()
    refreshActiveBackups()
  }

  fun refreshActiveBackups() {
    viewModelScope.launch(Dispatchers.IO) {
      val list = SafeBackupManager.listActiveBackups(getApplication())
      _uiState.update { it.copy(activeBackups = list) }
    }
  }

  fun openDirectCardRecoveryDialog() {
    val chosen = _uiState.value.discoveredFiles.filter { it.id in _uiState.value.selectedIds }
    if (chosen.isEmpty()) return
    val preflight = SafeBackupManager.checkStoragePreflight(getApplication(), chosen)
    _uiState.update {
      it.copy(
        showDirectCardDialog = true,
        storagePreflight = preflight,
      )
    }
  }

  fun dismissDirectCardRecoveryDialog() {
    _uiState.update { it.copy(showDirectCardDialog = false) }
  }

  fun runDirectWriteToCardOnly() {
    val candidate = currentCandidate()
    val state = _uiState.value
    val chosen = state.discoveredFiles.filter { it.id in state.selectedIds && (it.sizeBytes?.toLong() ?: 0L) > 0L }
    if (candidate == null || !candidate.hasPermission || chosen.isEmpty() || state.isBusy) {
      _uiState.update {
        it.copy(
          showDirectCardDialog = false,
          statusMessage = "Cannot write directly: check USB OTG connection or ensure selected files have confirmed EOF size.",
        )
      }
      return
    }

    _uiState.update {
      it.copy(
        showDirectCardDialog = false,
        isBusy = true,
        isExporting = true,
        cardWriteNoticeBanner = null,
        exportProgress = ActiveExportProgress(1, 1, "Planning direct SD card write...", 0.1f, 0.1f),
        statusMessage = "Option 1: Writing ${chosen.size} file(s) directly onto SD card...",
      )
    }

    viewModelScope.launch(Dispatchers.IO) {
      try {
        val folderName = performInPlaceDirectCardWrite(
          candidate = candidate,
          chosen = chosen,
          allDiscovered = state.discoveredFiles,
        )
        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            cardWriteNoticeIsError = false,
            cardWriteNoticeBanner = "DIRECT SD CARD WRITE SUCCEEDED!\nRestored ${chosen.size} file(s) into '$folderName' on the SD card. You can safely eject and verify on your camera or computer.",
            statusMessage = "Restored ${chosen.size} file(s) directly into '$folderName' on the SD card.",
          )
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            cardWriteNoticeIsError = true,
            cardWriteNoticeBanner = "DIRECT CARD WRITE ERROR: ${e.message}",
            statusMessage = "Direct card write failed: ${e.message}",
          )
        }
      }
    }
  }

  fun runSafeBackupThenWriteToCard(cleanAndRewriteCard: Boolean) {
    val candidate = currentCandidate()
    val state = _uiState.value
    val chosen = state.discoveredFiles.filter { it.id in state.selectedIds && (it.sizeBytes?.toLong() ?: 0L) > 0L }
    if (candidate == null || !candidate.hasPermission || chosen.isEmpty() || state.isBusy) {
      _uiState.update {
        it.copy(
          showDirectCardDialog = false,
          statusMessage = "Check USB OTG connection and valid file selection before starting.",
        )
      }
      return
    }

    val preflight = SafeBackupManager.checkStoragePreflight(getApplication(), chosen)
    if (!preflight.hasEnoughSpace) {
      val needMb = (preflight.requiredBytes + preflight.safetyMarginBytes).toDouble() / (1024.0 * 1024.0)
      val availMb = preflight.availableBytes.toDouble() / (1024.0 * 1024.0)
      _uiState.update {
        it.copy(
          storagePreflight = preflight,
          statusMessage = "NOT ENOUGH PHONE STORAGE! Required %.1f MB, available %.1f MB.".format(needMb, availMb),
        )
      }
      return
    }

    _uiState.update {
      it.copy(
        showDirectCardDialog = false,
        isBusy = true,
        isExporting = true,
        cardWriteNoticeBanner = null,
        exportProgress = ActiveExportProgress(1, chosen.size, "Step 1/2: Creating verified backup (SHA-256)...", 0f, 0f),
        statusMessage = "Option 2 (Step 1/2): Backing up ${chosen.size} file(s) to phone...",
      )
    }

    viewModelScope.launch(Dispatchers.IO) {
      var backupSession: SafeBackupSessionInfo? = null
      try {
        backupSession = ScsiReadOnlyBlockDevice.openReadOnly(usbManager, candidate).use { roDev ->
          SafeBackupManager.createVerifiedBackup(
            context = getApplication(),
            readOnlyDevice = roDev,
            selectedFiles = chosen,
            onProgress = { idx, total, name, fileFrac, overall ->
              _uiState.update { st ->
                st.copy(
                  exportProgress = ActiveExportProgress(
                    currentFileIndex = idx,
                    totalFiles = total,
                    currentFileName = "[SHA-256 Backup] $name",
                    fileFraction = fileFrac,
                    overallFraction = overall * 0.5f,
                  ),
                  statusMessage = "Step 1/2 Verified Backup ($idx/$total): $name (%.0f%%)".format(fileFrac * 100f),
                )
              }
            },
          )
        }
        refreshActiveBackups()

        val folderName = if (cleanAndRewriteCard) {
          performCleanAndRewriteFromBackup(candidate, backupSession)
        } else {
          performInPlaceDirectCardWrite(candidate, chosen, state.discoveredFiles, progressBase = 0.5f)
        }

        SafeBackupManager.markWriteSucceededSchedule60MinDelete(
          context = getApplication(),
          session = backupSession,
          targetCardFolder = folderName,
        )
        val refreshedBackups = SafeBackupManager.listActiveBackups(getApplication())

        val modeLabel = if (cleanAndRewriteCard) {
          "Quick-Clean card & rewrite from verified backup"
        } else {
          "Verified backup & in-place write back to card"
        }

        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            activeBackups = refreshedBackups,
            cardWriteNoticeIsError = false,
            cardWriteNoticeBanner = "SUCCESS ($modeLabel)!\n" +
              "Wrote ${backupSession.files.size} file(s) into '$folderName' on the SD card.\n" +
              "PLEASE EJECT & VERIFY ALL DATA ON YOUR CARD WITHIN 30 MINUTES!",
            statusMessage = "Card write succeeded! Verify your SD card within 30 minutes (backup remains protected in Tab 3).",
          )
        }
      } catch (e: Exception) {
        if (backupSession != null) {
          SafeBackupManager.markWriteFailedPreserveBackup(
            context = getApplication(),
            session = backupSession,
            errorMessage = e.message ?: "Unknown card write error",
          )
          val refreshedBackups = SafeBackupManager.listActiveBackups(getApplication())
          _uiState.update {
            it.copy(
              isBusy = false,
              isExporting = false,
              exportProgress = null,
              activeBackups = refreshedBackups,
              cardWriteNoticeIsError = true,
              cardWriteNoticeBanner = "CARD WRITE FAILED: ${e.message}\n" +
                "100% SAFE: Your SHA-256 verified backup (${backupSession.files.size} file(s)) is LOCKED on your phone (will NOT auto-delete). Open Tab '3. Saved' to export to Gallery or retry rewriting to the card.",
              statusMessage = "Card write error — Verified backup (${backupSession.files.size} file(s)) preserved safely in Tab 3!",
            )
          }
        } else {
          _uiState.update {
            it.copy(
              isBusy = false,
              isExporting = false,
              exportProgress = null,
              cardWriteNoticeIsError = true,
              cardWriteNoticeBanner = "BACKUP ERROR: ${e.message}",
              statusMessage = "Could not create phone backup: ${e.message}",
            )
          }
        }
      }
    }
  }

  fun cleanCardAndRewriteExistingBackup(session: SafeBackupSessionInfo) {
    val candidate = currentCandidate()
    if (candidate == null || !candidate.hasPermission || _uiState.value.isBusy) {
      _uiState.update {
        it.copy(statusMessage = "Plug in your USB OTG reader and grant permission in Tab 1 to clean & rewrite from backup.")
      }
      return
    }

    _uiState.update {
      it.copy(
        isBusy = true,
        isExporting = true,
        cardWriteNoticeBanner = null,
        exportProgress = ActiveExportProgress(1, session.files.size, "Preparing Quick-Clean & rewrite from backup...", 0.05f, 0.05f),
        statusMessage = "Quick-cleaning card directory & rewriting ${session.files.size} backed-up file(s)...",
      )
    }

    viewModelScope.launch(Dispatchers.IO) {
      try {
        val folderName = performCleanAndRewriteFromBackup(candidate, session, progressBase = 0f)
        SafeBackupManager.markWriteSucceededSchedule60MinDelete(
          context = getApplication(),
          session = session,
          targetCardFolder = folderName,
        )
        val refreshed = SafeBackupManager.listActiveBackups(getApplication())
        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            activeBackups = refreshed,
            cardWriteNoticeIsError = false,
            cardWriteNoticeBanner = "QUICK-CLEAN & REWRITE SUCCEEDED!\n" +
              "Rewrote ${session.files.size} file(s) cleanly into '$folderName' on the SD card.\n" +
              "PLEASE EJECT & VERIFY ALL DATA WITHIN 30 MINUTES!",
            statusMessage = "Rewrote backup to SD card! Please verify your card within 30 minutes.",
          )
        }
      } catch (e: Exception) {
        SafeBackupManager.markWriteFailedPreserveBackup(
          context = getApplication(),
          session = session,
          errorMessage = e.message ?: "Error rewriting backup to card",
        )
        val refreshed = SafeBackupManager.listActiveBackups(getApplication())
        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            activeBackups = refreshed,
            cardWriteNoticeIsError = true,
            cardWriteNoticeBanner = "CLEAN & REWRITE ERROR: ${e.message} (Your phone backup remains 100% intact).",
            statusMessage = "Error rewriting backup — Phone backup is still safe!",
          )
        }
      }
    }
  }

  fun exportBackupSessionToPhoneGallery(session: SafeBackupSessionInfo) {
    if (_uiState.value.isBusy) return
    _uiState.update {
      it.copy(isBusy = true, statusMessage = "Exporting ${session.files.size} file(s) from backup to Gallery / Downloads...")
    }
    viewModelScope.launch(Dispatchers.IO) {
      try {
        val exported = SafeBackupManager.exportBackupToPhoneMediaStore(getApplication(), session)
        _uiState.update { st ->
          st.copy(
            isBusy = false,
            recoveredRecords = exported + st.recoveredRecords,
            statusMessage = "Exported ${exported.size} file(s) to Gallery (Pictures/Movies/Recovered_SD) & Download/Recovered_SD!",
          )
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(isBusy = false, statusMessage = "Error exporting backup: ${e.message}")
        }
      }
    }
  }

  fun deleteBackupSessionNow(sessionId: String) {
    viewModelScope.launch(Dispatchers.IO) {
      SafeBackupManager.deleteBackupNow(getApplication(), sessionId)
      val refreshed = SafeBackupManager.listActiveBackups(getApplication())
      _uiState.update {
        it.copy(
          activeBackups = refreshed,
          statusMessage = "Deleted temporary backup from phone.",
        )
      }
    }
  }

  private fun performInPlaceDirectCardWrite(
    candidate: MassStorageCandidate,
    chosen: List<FfiDiscoveredFile>,
    allDiscovered: List<FfiDiscoveredFile>,
    progressBase: Float = 0f,
  ): String {
    val span = 1f - progressBase
    ScsiWritableBlockDevice.openForAuthorizedWrite(usbManager, candidate).use { rwDev ->
      FfiDirectWritePlanner(rwDev.geometry.sectorSize.toUInt()).use { planner ->
        while (true) {
          val req = planner.nextReadRequest() ?: break
          val bytes = rwDev.readSectorsBytes(req.startLba.toLong(), req.sectorCount.toInt())
          planner.provideReadData(req.startLba, bytes)
        }
        val targets = chosen.map { f ->
          FfiRecoveryFileTarget(
            id = f.id,
            filename = f.originalFilename?.takeIf { it.isNotBlank() }
              ?: "REC_%05d.%s".format(f.id.toLong(), f.formatExt.uppercase()),
            startLba = f.startLba,
            sizeBytes = f.sizeBytes ?: 0UL,
          )
        }
        val occupied = allDiscovered
          .filter { (it.sizeBytes?.toLong() ?: 0L) > 0L }
          .map { FfiOccupiedRange(startLba = it.startLba, sizeBytes = it.sizeBytes ?: 0UL) }

        val plan = planner.buildPlan(targets, occupied)
        rwDev.executePlan(plan) { frac, msg ->
          _uiState.update { st ->
            st.copy(
              exportProgress = ActiveExportProgress(
                currentFileIndex = chosen.size,
                totalFiles = chosen.size,
                currentFileName = msg,
                fileFraction = frac,
                overallFraction = progressBase + frac * span,
              ),
              statusMessage = msg,
            )
          }
        }
        return plan.targetFolderName
      }
    }
  }

  private fun performCleanAndRewriteFromBackup(
    candidate: MassStorageCandidate,
    backupSession: SafeBackupSessionInfo,
    progressBase: Float = 0.5f,
  ): String {
    val span = 1f - progressBase
    ScsiWritableBlockDevice.openForAuthorizedWrite(usbManager, candidate).use { rwDev ->
      FfiDirectWritePlanner(rwDev.geometry.sectorSize.toUInt()).use { planner ->
        while (true) {
          val req = planner.nextReadRequest() ?: break
          val bytes = rwDev.readSectorsBytes(req.startLba.toLong(), req.sectorCount.toInt())
          planner.provideReadData(req.startLba, bytes)
        }
        val targets = backupSession.files.map { f ->
          FfiRecoveryFileTarget(
            id = f.id,
            filename = f.filename,
            startLba = 0UL,
            sizeBytes = f.sizeBytes.toULong(),
          )
        }
        val filesById = backupSession.files.associate { it.id to File(it.localPath) }
        val plan = planner.buildCleanAndRewritePlan(targets)
        rwDev.executePlan(plan, backupFilesById = filesById) { frac, msg ->
          _uiState.update { st ->
            st.copy(
              exportProgress = ActiveExportProgress(
                currentFileIndex = backupSession.files.size,
                totalFiles = backupSession.files.size,
                currentFileName = msg,
                fileFraction = frac,
                overallFraction = progressBase + frac * span,
              ),
              statusMessage = msg,
            )
          }
        }
        return plan.targetFolderName
      }
    }
  }

  fun refreshUsbDevices() {
    val list = UsbMassStorageDiscovery.findMassStorageDevices(usbManager)
    val msg =
      when {
        list.isEmpty() -> "No USB Mass Storage (OTG) card reader detected. Plug your reader into the USB-C port."
        !list[0].hasPermission -> "Detected ${list[0].displayName} — tap 'Grant USB OTG' to unlock Read-Only mode."
        else -> "Ready (100% Read-Only): ${list[0].displayName}. Open Tab 2 and tap 'START SD CARD OTG SCAN'."
      }
    _uiState.update { state ->
      state.copy(
        usbCandidates = list,
        selectedCandidateIndex = state.selectedCandidateIndex.coerceIn(0, (list.size - 1).coerceAtLeast(0)),
        statusMessage = msg,
      )
    }
  }

  fun setStrictStopOnUnknownFormat(strict: Boolean) {
    _uiState.update { it.copy(strictStopOnUnknownFormat = strict) }
  }

  fun openPreviewDialog(item: FfiDiscoveredFile?) {
    _uiState.update { it.copy(previewingFile = item) }
  }

  fun requestUsbPermission() {
    val candidate = currentCandidate() ?: return
    UsbMassStorageDiscovery.requestPermission(getApplication(), usbManager, candidate.device)
    _uiState.update {
      it.copy(statusMessage = "Requesting USB OTG permission for ${candidate.displayName}...")
    }
  }

  fun runPhase1Read1000SectorsPoC() {
    val candidate = currentCandidate()
    if (candidate == null) {
      _uiState.update { it.copy(statusMessage = "No USB OTG card reader connected.") }
      return
    }
    if (!candidate.hasPermission) {
      requestUsbPermission()
      return
    }
    if (_uiState.value.isBusy) return

    viewModelScope.launch(Dispatchers.IO) {
      _uiState.update {
        it.copy(
          isBusy = true,
          statusMessage = "Opening SCSI Read-Only & reading first 1000 sectors...",
        )
      }
      try {
        ScsiReadOnlyBlockDevice.openReadOnly(usbManager, candidate).use { blockDev ->
          val geom = blockDev.geometry
          val sectorsToRead = minOf(1000L, geom.totalSectors).toInt()
          val totalBytes = sectorsToRead * geom.sectorSize
          val fullWindowBuf = ByteBuffer.allocateDirect(totalBytes)
          val burstBuf = ByteBuffer.allocateDirect(256 * geom.sectorSize)

          val t0 = System.nanoTime()
          var lba = 0L
          var remaining = sectorsToRead
          while (remaining > 0) {
            val step = minOf(256, remaining)
            val readBytes = blockDev.readSectorsDirect(lba, step, burstBuf)
            burstBuf.position(0)
            burstBuf.limit(readBytes)
            fullWindowBuf.put(burstBuf)
            lba += step.toLong()
            remaining -= step
          }
          val elapsedNs = (System.nanoTime() - t0).coerceAtLeast(1L)
          val elapsedMs = elapsedNs / 1_000_000L
          val speedMBps = (totalBytes.toDouble() / (1024.0 * 1024.0)) / (elapsedNs / 1_000_000_000.0)

          val rawHex = NativeZeroCopyBridge.nativeHexDumpDirectBuffer(
            directBuffer = fullWindowBuf,
            byteOffsetInBuf = 0,
            maxBytes = minOf(1024, totalBytes),
            displayBaseAddr = 0L,
          )

          fullWindowBuf.position(0)
          val windowCopy = ByteArray(totalBytes)
          fullWindowBuf.get(windowCopy)
          val report = ffiInspectBootWindow(windowCopy, geom.sectorSize.toUInt())

          _uiState.update {
            it.copy(
              isBusy = false,
              totalMB = geom.capacityBytes.toDouble() / (1024.0 * 1024.0),
              pocResult = PoC1000SectorResult(
                geometry = geom,
                elapsedMs = elapsedMs,
                readSpeedMBps = speedMBps,
                bootReport = report,
                rawFirstSectorsHex = rawHex,
              ),
              statusMessage = "Hardware check OK (%.1f MB/s). Tap 'Step 2: Scan Full Card' below to start recovery!".format(speedMBps),
            )
          }
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(
            isBusy = false,
            statusMessage = "USB OTG read error: ${e.message}",
          )
        }
      }
    }
  }

  fun startUsbStreamingScan() {
    val candidate = currentCandidate()
    if (candidate == null) {
      _uiState.update { it.copy(statusMessage = "No USB OTG card reader detected. Tap 'Refresh USB' in Tab 1.") }
      return
    }
    if (!candidate.hasPermission) {
      requestUsbPermission()
      return
    }
    if (_uiState.value.isBusy) return

    val strictMode = _uiState.value.strictStopOnUnknownFormat

    scanJob = viewModelScope.launch(Dispatchers.IO) {
      val app = getApplication<Application>()
      val thumbDir = File(app.cacheDir, "thumbs_live").apply {
        deleteRecursively()
        mkdirs()
      }
      val diagDir = File(app.getExternalFilesDir(null) ?: app.filesDir, "unsupported_diagnostics").apply {
        mkdirs()
      }

      _uiState.update {
        it.copy(
          isBusy = true,
          isScanning = true,
          scanProgressFraction = 0f,
          scannedMB = 0.0,
          discoveredFiles = emptyList(),
          selectedIds = emptySet(),
          unsupportedAlert = null,
          failSafeReport = null,
          lastExportSummary = null,
          statusMessage = "Opening card in 100% Read-Only mode & starting sector scan...",
        )
      }

      try {
        ScsiReadOnlyBlockDevice.openReadOnly(usbManager, candidate).use { blockDev ->
          val geom = blockDev.geometry
          val totalMB = geom.capacityBytes.toDouble() / (1024.0 * 1024.0)
          _uiState.update { it.copy(totalMB = totalMB) }

          FfiScanSession(
            sectorSize = geom.sectorSize.toUInt(),
            totalSectors = geom.totalSectors.toULong(),
            stopImmediatelyOnUnknown = strictMode,
            thumbCacheDir = thumbDir.absolutePath,
            diagnosticDir = diagDir.absolutePath,
          ).use { session ->
            val handleId = session.nativeHandleId().toLong()
            val burstSectors = 256
            val directBuf = ByteBuffer.allocateDirect(burstSectors * geom.sectorSize)

            var curLba = 0L
            val tStart = System.nanoTime()
            var lastUiRefreshMs = 0L

            while (isActive && curLba < geom.totalSectors) {
              val count = minOf(burstSectors.toLong(), geom.totalSectors - curLba).toInt()
              val validBytes = blockDev.readSectorsDirect(curLba, count, directBuf)

              val rc = NativeZeroCopyBridge.nativeFeedDirectBuffer(
                sessionHandle = handleId,
                startLba = curLba,
                directBuffer = directBuf,
                validBytes = validBytes,
              )

              if (rc == 1) {
                val alert = (session.lastStepResult() as? FfiStepResult.HaltedUnsupportedFormat)?.alert
                val partialFound = session.listDiscoveredFiles()
                val scannedBytes = (curLba + count).toDouble() * geom.sectorSize.toDouble()
                _uiState.update {
                  it.copy(
                    isBusy = false,
                    isScanning = false,
                    scannedMB = scannedBytes / (1024.0 * 1024.0),
                    scanProgressFraction = ((curLba + count).toFloat() / geom.totalSectors.toFloat()).coerceIn(0f, 1f),
                    discoveredFiles = partialFound,
                    unsupportedAlert = alert,
                    statusMessage = "FAIL-SAFE: Safely halted at LBA ${alert?.lba ?: curLba} due to unsupported format (${alert?.containerFamily}). Toggle off Fail-Safe if you want to skip unknown files and keep scanning.",
                  )
                }
                session.releaseHandle()
                return@launch
              } else if (rc < 0) {
                throw IllegalStateException("Zero-Copy JNI bridge error (code=$rc) at LBA $curLba")
              }

              curLba += count.toLong()

              val nowMs = System.currentTimeMillis()
              if (nowMs - lastUiRefreshMs >= 250L || curLba >= geom.totalSectors) {
                lastUiRefreshMs = nowMs
                val snap = session.progress()
                val foundCount = snap.discoveredCount.toInt()
                val scannedBytes = curLba.toDouble() * geom.sectorSize.toDouble()
                val elapsedSec = ((System.nanoTime() - tStart).coerceAtLeast(1L)) / 1_000_000_000.0
                val speed = (scannedBytes / (1024.0 * 1024.0)) / elapsedSec
                val files = session.listDiscoveredFiles()
                _uiState.update {
                  it.copy(
                    scanProgressFraction = (curLba.toFloat() / geom.totalSectors.toFloat()).coerceIn(0f, 1f),
                    scannedMB = scannedBytes / (1024.0 * 1024.0),
                    totalMB = totalMB,
                    liveSpeedMBps = speed,
                    discoveredFiles = files,
                    statusMessage = "Scanning %.0f%%: found $foundCount file(s) (%.1f MB/s)".format(
                      (curLba.toDouble() * 100.0 / geom.totalSectors.toDouble()),
                      speed,
                    ),
                  )
                }
              }
            }

            if (isActive) {
              val finishStep = session.finish()
              val finalFiles = session.listDiscoveredFiles()
              val finishAlert = (finishStep as? FfiStepResult.HaltedUnsupportedFormat)?.alert
              _uiState.update {
                it.copy(
                  isBusy = false,
                  isScanning = false,
                  scanProgressFraction = 1f,
                  scannedMB = totalMB,
                  discoveredFiles = finalFiles,
                  unsupportedAlert = finishAlert,
                  statusMessage = if (finishAlert != null) {
                    "Safely halted near end of card due to unknown format at LBA ${finishAlert.lba}."
                  } else {
                    "Scan complete! Found ${finalFiles.size} file(s). Select items and choose 'Save to Phone' or 'Restore to SD Card'."
                  },
                )
              }
            } else {
              val partialFiles = session.listDiscoveredFiles()
              _uiState.update {
                it.copy(
                  isBusy = false,
                  isScanning = false,
                  discoveredFiles = partialFiles,
                  statusMessage = "Scan paused & USB released safely (kept ${partialFiles.size} found file(s)).",
                )
              }
            }
            session.releaseHandle()
          }
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(
            isBusy = false,
            isScanning = false,
            statusMessage = "Scan stopped due to USB read error: ${e.message}",
          )
        }
      }
    }
  }

  fun stopActiveScan() {
    scanJob?.cancel()
  }

  fun toggleSelection(id: ULong) {
    _uiState.update { state ->
      val next = state.selectedIds.toMutableSet()
      if (!next.add(id)) next.remove(id)
      state.copy(selectedIds = next)
    }
  }

  fun selectAllFiles() {
    _uiState.update { state ->
      val allIds = state.discoveredFiles.map { it.id }.toSet()
      val next = if (state.selectedIds.size == allIds.size) emptySet() else allIds
      state.copy(selectedIds = next)
    }
  }

  fun exportSingleFile(item: FfiDiscoveredFile) {
    _uiState.update { it.copy(selectedIds = setOf(item.id), previewingFile = null) }
    exportSelectedFiles()
  }

  fun exportSelectedFiles() {
    val candidate = currentCandidate()
    val chosen = _uiState.value.discoveredFiles.filter { it.id in _uiState.value.selectedIds }
    if (candidate == null) {
      _uiState.update { it.copy(statusMessage = "No USB OTG card reader detected to read original data.") }
      return
    }
    if (!candidate.hasPermission) {
      requestUsbPermission()
      return
    }
    if (chosen.isEmpty() || _uiState.value.isBusy) return

    viewModelScope.launch(Dispatchers.IO) {
      _uiState.update {
        it.copy(
          isBusy = true,
          isExporting = true,
          exportProgress = ActiveExportProgress(
            currentFileIndex = 1,
            totalFiles = chosen.size,
            currentFileName = chosen[0].originalFilename ?: "File #1",
            fileFraction = 0f,
            overallFraction = 0f,
          ),
          statusMessage = "Saving 0/${chosen.size} file(s) to phone...",
        )
      }
      val newlyExported = mutableListOf<ExportedMediaRecord>()
      var skippedUnknownEof = 0
      try {
        ScsiReadOnlyBlockDevice.openReadOnly(usbManager, candidate).use { blockDev ->
          for ((idx, item) in chosen.withIndex()) {
            val label = item.originalFilename ?: "RECOVERED_${item.id}.${item.formatExt}"
            if (item.sizeBytes == null) {
              skippedUnknownEof++
              continue
            }
            val record = MediaStoreRecoveryExporter.exportRecoveredFile(
              context = getApplication(),
              device = blockDev,
              item = item,
              onByteProgress = { written, total ->
                val fileFrac = (written.toFloat() / total.coerceAtLeast(1L).toFloat()).coerceIn(0f, 1f)
                val overall = ((idx.toFloat() + fileFrac) / chosen.size.toFloat()).coerceIn(0f, 1f)
                _uiState.update { st ->
                  st.copy(
                    exportProgress = ActiveExportProgress(
                      currentFileIndex = idx + 1,
                      totalFiles = chosen.size,
                      currentFileName = label,
                      fileFraction = fileFrac,
                      overallFraction = overall,
                    ),
                    statusMessage = "Saving file ${idx + 1}/${chosen.size}: $label (%.0f%%)".format(fileFrac * 100f),
                  )
                }
              },
            )
            newlyExported.add(record)
          }
        }

        val skipNote = if (skippedUnknownEof > 0) " (Skipped $skippedUnknownEof file(s) with unconfirmed EOF)." else ""
        _uiState.update { st ->
          st.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            recoveredRecords = newlyExported + st.recoveredRecords,
            lastExportSummary = "Saved ${newlyExported.size} file(s) successfully!$skipNote JPG/HIF/DNG appear in Gallery (Pictures/Recovered_SD), videos in Movies/Recovered_SD, and RAW files in Download/Recovered_SD. Open Tab '3. Saved' to view now!",
            statusMessage = "Saved ${newlyExported.size} file(s)! Open Tab '3. Saved (${newlyExported.size + st.recoveredRecords.size})' to view.",
          )
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(
            isBusy = false,
            isExporting = false,
            exportProgress = null,
            recoveredRecords = newlyExported + it.recoveredRecords,
            statusMessage = "Export error: ${e.message}",
          )
        }
      }
    }
  }

  fun runBuiltInZeroCopySelfTest(triggerFailSafe: Boolean) {
    if (_uiState.value.isBusy) return
    viewModelScope.launch(Dispatchers.IO) {
      val app = getApplication<Application>()
      val thumbDir = File(app.cacheDir, "thumbs_selftest").apply {
        deleteRecursively()
        mkdirs()
      }
      val diagDir = File(app.getExternalFilesDir(null) ?: app.filesDir, "unsupported_diagnostics").apply {
        mkdirs()
      }

      val sectorSize = 512
      val totalSectors = 256L
      val directBuf = ByteBuffer.allocateDirect(totalSectors.toInt() * sectorSize)

      val vbr = ByteArray(512)
      vbr[0] = 0xEB.toByte()
      vbr[1] = 0x76
      vbr[2] = 0x90.toByte()
      "EXFAT   ".toByteArray().copyInto(vbr, 3)
      vbr[72] = 0x00
      vbr[73] = 0x01
      vbr[88] = 32
      vbr[108] = 9
      vbr[109] = 3
      vbr[510] = 0x55
      vbr[511] = 0xAA.toByte()
      directBuf.position(0)
      directBuf.put(vbr)

      val miniJpeg = byteArrayOf(
        0xFF.toByte(), 0xD8.toByte(),
        0xFF.toByte(), 0xE0.toByte(), 0x00, 0x10,
        'J'.code.toByte(), 'F'.code.toByte(), 'I'.code.toByte(), 'F'.code.toByte(), 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00,
        0xFF.toByte(), 0xDA.toByte(), 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00,
      ) + ByteArray(200) { 0x4A } + byteArrayOf(0xFF.toByte(), 0xD9.toByte())
      directBuf.position(32 * sectorSize)
      directBuf.put(miniJpeg)

      val raf = ByteArray(160 + miniJpeg.size + 512)
      "FUJIFILMCCD-RAW 0201".toByteArray().copyInto(raf, 0)
      "GFX100S II".toByteArray().copyInto(raf, 28)
      ByteBuffer.wrap(raf).apply {
        putInt(84, 160)
        putInt(88, miniJpeg.size)
        putInt(92, 160 + miniJpeg.size)
        putInt(96, 64)
        putInt(100, 160 + miniJpeg.size + 64)
        putInt(104, 448)
      }
      miniJpeg.copyInto(raf, 160)
      directBuf.position(48 * sectorSize)
      directBuf.put(raf)

      if (triggerFailSafe) {
        directBuf.position(96 * sectorSize)
        directBuf.put("FOVb".toByteArray())
      }

      val bootCopy = ByteArray(64 * sectorSize)
      directBuf.position(0)
      directBuf.get(bootCopy)
      val bootReport = ffiInspectBootWindow(bootCopy, 512u)
      val hex = NativeZeroCopyBridge.nativeHexDumpDirectBuffer(directBuf, 0, 256, 0L)

      FfiScanSession(
        sectorSize = 512u,
        totalSectors = totalSectors.toULong(),
        stopImmediatelyOnUnknown = _uiState.value.strictStopOnUnknownFormat,
        thumbCacheDir = thumbDir.absolutePath,
        diagnosticDir = diagDir.absolutePath,
      ).use { session ->
        val rc = NativeZeroCopyBridge.nativeFeedDirectBuffer(
          sessionHandle = session.nativeHandleId().toLong(),
          startLba = 0L,
          directBuffer = directBuf,
          validBytes = totalSectors.toInt() * sectorSize,
        )
        val alert = if (rc == 1) {
          (session.lastStepResult() as? FfiStepResult.HaltedUnsupportedFormat)?.alert
        } else {
          (session.finish() as? FfiStepResult.HaltedUnsupportedFormat)?.alert
        }
        val files = session.listDiscoveredFiles()
        _uiState.update {
          it.copy(
            pocResult = PoC1000SectorResult(
              geometry = ScsiDriveGeometry("VIRTUAL", "Rust Zero-Copy SelfTest", "1.0", totalSectors, 512),
              elapsedMs = 1L,
              readSpeedMBps = 128.0,
              bootReport = bootReport,
              rawFirstSectorsHex = hex,
            ),
            scanProgressFraction = if (alert != null) 0.38f else 1f,
            scannedMB = 0.13,
            totalMB = 0.13,
            discoveredFiles = files,
            unsupportedAlert = alert,
            failSafeReport = null,
            statusMessage = if (alert != null) {
              "Fail-Safe Demo OK: Stopped immediately at LBA ${alert.lba} (${alert.containerFamily}) & saved 64KB header sample!"
            } else {
              "Self-Test OK: Parsed ${files.size} sample file(s) (.JPG, .RAF)."
            },
          )
        }
        session.releaseHandle()
      }
    }
  }

  fun generateFailSafeFixReport() {
    val state = _uiState.value
    val alert = state.unsupportedAlert ?: return
    if (state.isBusy) return

    viewModelScope.launch(Dispatchers.IO) {
      try {
        val readerName = currentCandidate()?.displayName
        val fsHint = state.pocResult?.bootReport?.filesystemType
        val bundle = FailSafeReportExporter.createFixReport(
          context = getApplication(),
          alert = alert,
          cardReaderLabel = readerName,
          cardTotalMB = state.totalMB,
          filesystemHint = fsHint,
        )
        _uiState.update {
          it.copy(
            failSafeReport = bundle,
            statusMessage = "Created diagnostic fix report: ${bundle.humanLocation}",
          )
        }
      } catch (e: Exception) {
        _uiState.update {
          it.copy(statusMessage = "Error creating Fail-Safe report: ${e.message}")
        }
      }
    }
  }

  private fun currentCandidate(): MassStorageCandidate? {
    val s = _uiState.value
    return s.usbCandidates.getOrNull(s.selectedCandidateIndex)
  }
}
