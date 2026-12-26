package com.recovery.sdcard.usb

import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.hardware.usb.UsbConstants
import android.hardware.usb.UsbDevice
import android.hardware.usb.UsbEndpoint
import android.hardware.usb.UsbInterface
import android.hardware.usb.UsbManager
import android.os.Build

data class MassStorageCandidate(
  val device: UsbDevice,
  val usbInterface: UsbInterface,
  val endpointIn: UsbEndpoint,
  val endpointOut: UsbEndpoint,
  val hasPermission: Boolean,
) {
  val displayName: String
    get() {
      val mfg = device.manufacturerName?.trim().orEmpty()
      val prod = device.productName?.trim().orEmpty()
      val label = listOf(mfg, prod).filter { it.isNotEmpty() }.joinToString(" ")
      return if (label.isNotEmpty()) label else "USB Card Reader (${device.vendorId}:${device.productId})"
    }
}

object UsbMassStorageDiscovery {
  const val ACTION_USB_PERMISSION = "com.recovery.sdcard.USB_PERMISSION"
  private const val SUBCLASS_SCSI = 0x06
  private const val PROTOCOL_BOT = 0x50

  fun findMassStorageDevices(usbManager: UsbManager): List<MassStorageCandidate> {
    val results = mutableListOf<MassStorageCandidate>()
    for (device in usbManager.deviceList.values) {
      for (i in 0 until device.interfaceCount) {
        val intf = device.getInterface(i)
        val isBotMassStorage =
          intf.interfaceClass == UsbConstants.USB_CLASS_MASS_STORAGE &&
            (intf.interfaceSubclass == SUBCLASS_SCSI || intf.interfaceSubclass == 0x02 || intf.interfaceSubclass == 0x05) &&
            intf.interfaceProtocol == PROTOCOL_BOT
        if (!isBotMassStorage) continue

        var epIn: UsbEndpoint? = null
        var epOut: UsbEndpoint? = null
        for (e in 0 until intf.endpointCount) {
          val ep = intf.getEndpoint(e)
          if (ep.type == UsbConstants.USB_ENDPOINT_XFER_BULK) {
            if (ep.direction == UsbConstants.USB_DIR_IN) {
              epIn = ep
            } else {
              epOut = ep
            }
          }
        }
        if (epIn != null && epOut != null) {
          results.add(
            MassStorageCandidate(
              device = device,
              usbInterface = intf,
              endpointIn = epIn,
              endpointOut = epOut,
              hasPermission = usbManager.hasPermission(device),
            )
          )
        }
      }
    }
    return results
  }

  fun requestPermission(context: Context, usbManager: UsbManager, device: UsbDevice) {
    val intent = Intent(ACTION_USB_PERMISSION).apply {
      setPackage(context.packageName)
    }
    val flags =
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
        // Explicit intent + MUTABLE so UsbManager can populate EXTRA_DEVICE & EXTRA_PERMISSION_GRANTED
        PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
      } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
        PendingIntent.FLAG_MUTABLE or PendingIntent.FLAG_UPDATE_CURRENT
      } else {
        PendingIntent.FLAG_UPDATE_CURRENT
      }
    val pendingIntent = PendingIntent.getBroadcast(context, 0, intent, flags)
    usbManager.requestPermission(device, pendingIntent)
  }
}
