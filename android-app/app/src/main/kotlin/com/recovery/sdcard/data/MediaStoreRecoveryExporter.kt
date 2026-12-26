package com.recovery.sdcard.data

import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.provider.MediaStore
import com.recovery.sdcard.usb.ScsiReadOnlyBlockDevice
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.OutputStream
import java.nio.ByteBuffer
import uniffi.recovery_ffi.FfiDiscoveredFile

data class ExportedMediaRecord(
  val sourceId: ULong,
  val displayName: String,
  val formatExt: String,
  val sizeBytes: Long,
  val humanLocation: String,
  val contentUri: Uri?,
  val thumbnailPath: String?,
)

/**
 * Streams recovered camera images, RAW files, and videos directly from Read-Only USB sectors in 128 KB blocks:
 * - Standard gallery images (`.JPG`, `.JPEG`, `.HIF`, `.HEIC`, `.DNG`) -> `Pictures/Recovered_SD`
 * - Videos (`.MOV`, `.MP4`, `.AVI`, `.MKV`, etc.) -> `Movies/Recovered_SD`
 * - Proprietary camera RAWs (`.ARW`, `.RAF`, `.CR3`, `.CR2`, `.NEF`, `.RW2`, `.ORF`) -> `Download/Recovered_SD`
 */
object MediaStoreRecoveryExporter {

  fun exportRecoveredFile(
    context: Context,
    device: ScsiReadOnlyBlockDevice,
    item: FfiDiscoveredFile,
    onByteProgress: (writtenBytes: Long, totalBytes: Long) -> Unit = { _, _ -> },
  ): ExportedMediaRecord {
    val totalBytes = item.sizeBytes?.toLong()
      ?: throw IOException("File at LBA ${item.startLba} has no confirmed end-of-file (EOF) — export skipped to prevent creating a corrupted file.")
    require(totalBytes > 0L) { "Invalid file size: $totalBytes" }

    val extUpper = item.formatExt.uppercase()
    val fileName = item.originalFilename?.takeIf { it.isNotBlank() }
      ?: "RECOVERED_LBA%d_%04d.%s".format(item.startLba.toLong(), item.id.toLong(), extUpper)
    val mimeType = mimeForExtension(extUpper)
    val saveToGalleryPictures = extUpper in setOf("JPG", "JPEG", "HIF", "HEIC", "DNG")
    val saveToGalleryMovies = extUpper in setOf(
      "MOV", "QT", "MP4", "M4V", "F4V", "CRM", "3GP", "3G2",
      "AVI", "MKV", "WEBM", "MXF", "MTS", "M2TS", "TS", "MPG", "MPEG",
    )

    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
      val resolver = context.contentResolver
      val (collectionUri, relativeFolder, humanLoc) =
        when {
          saveToGalleryPictures -> Triple(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_PICTURES + "/Recovered_SD",
            "Gallery Photos (Pictures/Recovered_SD/$fileName)",
          )
          saveToGalleryMovies -> Triple(
            MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_MOVIES + "/Recovered_SD",
            "Gallery Videos (Movies/Recovered_SD/$fileName)",
          )
          else -> Triple(
            MediaStore.Downloads.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_DOWNLOADS + "/Recovered_SD",
            "Downloads (Download/Recovered_SD/$fileName)",
          )
        }

      val values = ContentValues().apply {
        put(MediaStore.MediaColumns.DISPLAY_NAME, fileName)
        put(MediaStore.MediaColumns.MIME_TYPE, mimeType)
        put(MediaStore.MediaColumns.RELATIVE_PATH, relativeFolder)
        put(MediaStore.MediaColumns.IS_PENDING, 1)
      }
      val uri = resolver.insert(collectionUri, values)
        ?: throw IOException("Could not create destination file in $relativeFolder.")
      try {
        resolver.openOutputStream(uri)?.use { out ->
          streamSectorsToOutput(device, item.startLba.toLong(), totalBytes, out, onByteProgress)
        } ?: throw IOException("Could not open MediaStore output stream.")

        val doneValues = ContentValues().apply {
          put(MediaStore.MediaColumns.IS_PENDING, 0)
        }
        resolver.update(uri, doneValues, null, null)

        return ExportedMediaRecord(
          sourceId = item.id,
          displayName = fileName,
          formatExt = extUpper,
          sizeBytes = totalBytes,
          humanLocation = humanLoc,
          contentUri = uri,
          thumbnailPath = item.thumbnailPath,
        )
      } catch (e: Exception) {
        resolver.delete(uri, null, null)
        throw e
      }
    } else {
      val baseDir = File(
        context.getExternalFilesDir(Environment.DIRECTORY_PICTURES),
        "Recovered_SD",
      )
      baseDir.mkdirs()
      val target = File(baseDir, fileName)
      FileOutputStream(target).use { out ->
        streamSectorsToOutput(device, item.startLba.toLong(), totalBytes, out, onByteProgress)
      }
      return ExportedMediaRecord(
        sourceId = item.id,
        displayName = fileName,
        formatExt = extUpper,
        sizeBytes = totalBytes,
        humanLocation = target.absolutePath,
        contentUri = Uri.fromFile(target),
        thumbnailPath = item.thumbnailPath,
      )
    }
  }

  private fun streamSectorsToOutput(
    device: ScsiReadOnlyBlockDevice,
    startLba: Long,
    totalBytes: Long,
    out: OutputStream,
    onByteProgress: (Long, Long) -> Unit,
  ) {
    val sectorSize = device.geometry.sectorSize
    val chunkSectors = 256 // 128 KB per SCSI READ(10) burst
    val directBuf = ByteBuffer.allocateDirect(chunkSectors * sectorSize)
    val heapTransfer = ByteArray(chunkSectors * sectorSize)

    var curLba = startLba
    var remainingBytes = totalBytes
    var writtenSoFar = 0L

    while (remainingBytes > 0L) {
      val neededSectors = ((remainingBytes + sectorSize - 1L) / sectorSize)
        .coerceAtMost(chunkSectors.toLong())
        .toInt()
      val bytesRead = device.readSectorsDirect(curLba, neededSectors, directBuf)
      val toWrite = minOf(remainingBytes, bytesRead.toLong()).toInt()
      directBuf.position(0)
      directBuf.get(heapTransfer, 0, toWrite)
      out.write(heapTransfer, 0, toWrite)

      remainingBytes -= toWrite.toLong()
      writtenSoFar += toWrite.toLong()
      curLba += neededSectors.toLong()
      onByteProgress(writtenSoFar, totalBytes)
    }
    out.flush()
  }

  fun mimeForExtension(ext: String): String =
    when (ext.uppercase()) {
      "JPG", "JPEG" -> "image/jpeg"
      "HIF", "HEIC" -> "image/heic"
      "DNG" -> "image/x-adobe-dng"
      "ARW" -> "image/x-sony-arw"
      "RAF" -> "image/x-fuji-raf"
      "CR3" -> "image/x-canon-cr3"
      "CR2" -> "image/x-canon-cr2"
      "NEF" -> "image/x-nikon-nef"
      "RW2" -> "image/x-panasonic-rw2"
      "ORF" -> "image/x-olympus-orf"
      "MOV", "QT" -> "video/quicktime"
      "MP4", "M4V", "F4V", "CRM" -> "video/mp4"
      "3GP" -> "video/3gpp"
      "3G2" -> "video/3gpp2"
      "AVI" -> "video/x-msvideo"
      "MKV" -> "video/x-matroska"
      "WEBM" -> "video/webm"
      "MXF" -> "application/mxf"
      "MTS", "M2TS", "TS" -> "video/mp2t"
      "MPG", "MPEG" -> "video/mpeg"
      else -> "application/octet-stream"
    }
}
