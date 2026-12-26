package com.recovery.sdcard

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.hardware.usb.UsbManager
import android.os.Build
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material3.Surface
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.core.app.ActivityCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.recovery.sdcard.ui.RecoveryDashboardScreen
import com.recovery.sdcard.ui.RecoveryViewModel
import com.recovery.sdcard.ui.theme.SDCardRecoveryTheme
import com.recovery.sdcard.usb.UsbMassStorageDiscovery

class MainActivity : ComponentActivity() {
  private val viewModel: RecoveryViewModel by viewModels()

  private val usbEventsReceiver = object : BroadcastReceiver() {
    override fun onReceive(context: Context?, intent: Intent?) {
      when (intent?.action) {
        UsbMassStorageDiscovery.ACTION_USB_PERMISSION,
        UsbManager.ACTION_USB_DEVICE_ATTACHED,
        UsbManager.ACTION_USB_DEVICE_DETACHED -> {
          viewModel.refreshUsbDevices()
        }
      }
    }
  }

  override fun onCreate(savedInstanceState: Bundle?) {
    super.onCreate(savedInstanceState)

    val filter = IntentFilter().apply {
      addAction(UsbMassStorageDiscovery.ACTION_USB_PERMISSION)
      addAction(UsbManager.ACTION_USB_DEVICE_ATTACHED)
      addAction(UsbManager.ACTION_USB_DEVICE_DETACHED)
    }
    ContextCompat.registerReceiver(
      this,
      usbEventsReceiver,
      filter,
      ContextCompat.RECEIVER_NOT_EXPORTED,
    )

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
      ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
    ) {
      ActivityCompat.requestPermissions(this, arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1001)
    }

    enableEdgeToEdge()
    setContent {
      SDCardRecoveryTheme {
        val uiState by viewModel.uiState.collectAsStateWithLifecycle()
        Surface(modifier = Modifier.fillMaxSize()) {
          RecoveryDashboardScreen(
            state = uiState,
            onRefreshUsb = viewModel::refreshUsbDevices,
            onRequestPermission = viewModel::requestUsbPermission,
            onRunPhase1PoC = viewModel::runPhase1Read1000SectorsPoC,
            onStartScan = viewModel::startUsbStreamingScan,
            onStopScan = viewModel::stopActiveScan,
            onSetStrictStop = viewModel::setStrictStopOnUnknownFormat,
            onToggleSelect = viewModel::toggleSelection,
            onSelectAll = viewModel::selectAllFiles,
            onOpenPreview = viewModel::openPreviewDialog,
            onExportSingle = viewModel::exportSingleFile,
            onExportSelected = viewModel::exportSelectedFiles,
            onOpenDirectCardDialog = viewModel::openDirectCardRecoveryDialog,
            onDismissDirectCardDialog = viewModel::dismissDirectCardRecoveryDialog,
            onRunDirectWriteOnly = viewModel::runDirectWriteToCardOnly,
            onRunBackupThenWriteCard = viewModel::runSafeBackupThenWriteToCard,
            onCleanAndRewriteFromBackup = viewModel::cleanCardAndRewriteExistingBackup,
            onExportBackupToGallery = viewModel::exportBackupSessionToPhoneGallery,
            onDeleteBackupNow = viewModel::deleteBackupSessionNow,
            onGenerateFailSafeReport = viewModel::generateFailSafeFixReport,
            onRunSelfTestSupported = { viewModel.runBuiltInZeroCopySelfTest(triggerFailSafe = false) },
            onRunSelfTestFailSafe = { viewModel.runBuiltInZeroCopySelfTest(triggerFailSafe = true) },
          )
        }
      }
    }
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    if (intent.action == UsbManager.ACTION_USB_DEVICE_ATTACHED) {
      viewModel.refreshUsbDevices()
    }
  }

  override fun onDestroy() {
    try {
      unregisterReceiver(usbEventsReceiver)
    } catch (_: Exception) {
    }
    super.onDestroy()
  }
}
