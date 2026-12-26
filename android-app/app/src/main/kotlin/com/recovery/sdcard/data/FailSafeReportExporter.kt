package com.recovery.sdcard.data

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.OutputStream
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.zip.ZipEntry
import java.util.zip.ZipOutputStream
import uniffi.recovery_ffi.FfiUnsupportedAlert
import uniffi.recovery_ffi.ffiFormatHexDump

data class FailSafeReportBundle(
  val fileName: String,
  val humanLocation: String,
  val zipUri: Uri?,
  val summaryText: String,
)

/**
 * Generates a self-contained Fail-Safe Diagnostic & Fix Report package (`.zip`) inside
 * `Download/Recovered_SD/FailSafe_Reports/` containing:
 * 1. `report_summary.txt` (Device/Card metadata + Alert reason + 2KB Hex/ASCII header dump)
 * 2. `unsupported_lba_<N>.json`
 * 3. `unsupported_lba_<N>.header64k.bin` (Raw 64KB header slice for building new Rust format parsers)
 */
object FailSafeReportExporter {

  fun createFixReport(
    context: Context,
    alert: FfiUnsupportedAlert,
    cardReaderLabel: String?,
    cardTotalMB: Double,
    filesystemHint: String?,
  ): FailSafeReportBundle {
    val ts = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
    val extTag = alert.extensionHint?.takeIf { it.isNotBlank() } ?: "UNKNOWN"
    val zipFileName = "FailSafe_FixReport_${extTag}_LBA${alert.lba}_$ts.zip"

    val rawBinBytes: ByteArray? = alert.savedBinPath
      ?.let { File(it) }
      ?.takeIf { it.exists() && it.canRead() }
      ?.readBytes()

    val rawJsonBytes: ByteArray? = alert.savedJsonPath
      ?.let { File(it) }
      ?.takeIf { it.exists() && it.canRead() }
      ?.readBytes()

    val hexDump2Kb = if (rawBinBytes != null && rawBinBytes.isNotEmpty()) {
      ffiFormatHexDump(rawBinBytes, alert.byteOffset, minOf(2048, rawBinBytes.size).toUInt())
    } else {
      "(64KB binary sample not found; Magic 32B = ${alert.magicHex32b})"
    }

    val summaryText = buildString {
      appendLine("=== FAIL-SAFE DIAGNOSTIC REPORT (NEW FORMAT REQUEST) ===")
      appendLine("Timestamp       : $ts")
      appendLine("Android Device  : ${Build.MANUFACTURER} ${Build.MODEL} (SDK ${Build.VERSION.SDK_INT})")
      appendLine("USB OTG Reader  : ${cardReaderLabel ?: "Unknown / Demo"}")
      appendLine("Card Capacity   : %.2f MB".format(cardTotalMB))
      appendLine("Filesystem      : ${filesystemHint ?: "VBR not yet read"}")
      appendLine()
      appendLine("--- UNSUPPORTED FORMAT DETAILS ---")
      appendLine("Sector LBA      : ${alert.lba}")
      appendLine("Byte Offset     : ${alert.byteOffset}")
      appendLine("Extension Hint  : ${alert.extensionHint ?: "(None)"}")
      appendLine("Camera Make     : ${alert.cameraMakeHint ?: "(None)"}")
      appendLine("Container Family: ${alert.containerFamily}")
      appendLine("Stop Reason     : ${alert.reason}")
      appendLine("Magic 32-Byte   : ${alert.magicHex32b}")
      appendLine("Sample Size     : ${rawBinBytes?.size ?: 0} bytes")
      appendLine()
      appendLine("--- FIRST 2048 BYTES HEADER HEX DUMP ---")
      appendLine(hexDump2Kb)
    }

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      val resolver = context.contentResolver
      val relativeFolder = Environment.DIRECTORY_DOWNLOADS + "/Recovered_SD/FailSafe_Reports"
      val values = ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, zipFileName)
        put(MediaStore.MediaColumns.MIME_TYPE, "application/zip")
        put(MediaStore.MediaColumns.RELATIVE_PATH, relativeFolder)
        put(MediaStore.MediaColumns.IS_PENDING, 1)
      }
      val uri = resolver.insert(MediaStore.Downloads.EXTERNAL_CONTENT_URI, values)
        ?: throw IOException("Could not create report package in Download/Recovered_SD/FailSafe_Reports.")
      try {
        resolver.openOutputStream(uri)?.use { out ->
          writeReportZip(out, summaryText, rawJsonBytes, rawBinBytes, alert.lba)
        } ?: throw IOException("Could not open output stream for .zip report.")

        val done = ContentValues().apply {
          put(MediaStore.MediaColumns.IS_PENDING, 0)
        }
        resolver.update(uri, done, null, null)

        return FailSafeReportBundle(
          fileName = zipFileName,
          humanLocation = "Download/Recovered_SD/FailSafe_Reports/$zipFileName",
          zipUri = uri,
          summaryText = summaryText,
        )
      } catch (e: Exception) {
        resolver.delete(uri, null, null)
        throw e
      }
    } else {
      val dir = File(
        context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS),
        "Recovered_SD/FailSafe_Reports",
      )
      dir.mkdirs()
      val target = File(dir, zipFileName)
      FileOutputStream(target).use { out ->
        writeReportZip(out, summaryText, rawJsonBytes, rawBinBytes, alert.lba)
      }
      return FailSafeReportBundle(
        fileName = zipFileName,
        humanLocation = target.absolutePath,
        zipUri = Uri.fromFile(target),
        summaryText = summaryText,
      )
    }
  }

  private fun writeReportZip(
    out: OutputStream,
    summaryText: String,
    rawJsonBytes: ByteArray?,
    rawBinBytes: ByteArray?,
    lba: ULong,
  ) {
    ZipOutputStream(out).use { zip ->
      zip.putNextEntry(ZipEntry("report_summary.txt"))
      zip.write(summaryText.toByteArray(Charsets.UTF_8))
      zip.closeEntry()

      if (rawJsonBytes != null) {
        zip.putNextEntry(ZipEntry("unsupported_lba_${lba}.json"))
        zip.write(rawJsonBytes)
        zip.closeEntry()
      }

      if (rawBinBytes != null) {
        zip.putNextEntry(ZipEntry("unsupported_lba_${lba}.header64k.bin"))
        zip.write(rawBinBytes)
        zip.closeEntry()
      }
      zip.finish()
    }
  }
}
