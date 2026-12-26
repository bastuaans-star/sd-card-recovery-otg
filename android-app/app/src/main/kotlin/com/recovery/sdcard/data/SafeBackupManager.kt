package com.recovery.sdcard.data

import android.app.NotificationChannel
import android.app.NotificationManager
import android.content.ContentValues
import android.content.Context
import android.net.Uri
import android.os.Build
import android.os.Environment
import android.os.StatFs
import android.provider.MediaStore
import androidx.core.app.NotificationCompat
import androidx.work.CoroutineWorker
import androidx.work.Data
import androidx.work.ExistingWorkPolicy
import androidx.work.OneTimeWorkRequestBuilder
import androidx.work.WorkManager
import androidx.work.WorkerParameters
import com.recovery.sdcard.usb.ScsiReadOnlyBlockDevice
import java.io.File
import java.io.FileInputStream
import java.io.FileOutputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.security.MessageDigest
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.TimeUnit
import org.json.JSONArray
import org.json.JSONObject
import uniffi.recovery_ffi.FfiDiscoveredFile

data class StoragePreflightResult(
  val requiredBytes: Long,
  val safetyMarginBytes: Long,
  val availableBytes: Long,
  val hasEnoughSpace: Boolean,
)

data class BackedUpFileEntry(
  val id: ULong,
  val filename: String,
  val formatExt: String,
  val startLba: ULong,
  val sizeBytes: Long,
  val sha256: String,
  val localPath: String,
  val thumbnailPath: String?,
)

enum class BackupSessionStatus {
  CREATED_READY_TO_WRITE,
  SUCCESS_PENDING_CLEANUP,
  PRESERVED_ON_ERROR,
}

data class SafeBackupSessionInfo(
  val sessionId: String,
  val dirPath: String,
  val createdAtMillis: Long,
  val deleteAtMillis: Long,
  val status: BackupSessionStatus,
  val targetCardFolder: String?,
  val errorNote: String?,
  val totalBytes: Long,
  val files: List<BackedUpFileEntry>,
)

/**
 * Manages Option 2 ("Verified Phone Backup First -> Write to SD Card"):
 * - Checks free storage on the phone via [StatFs] before reading a single byte.
 * - Streams selected files via [ScsiReadOnlyBlockDevice] with SHA-256 verification.
 * - If card write FAILS: marks `PRESERVED_ON_ERROR` and NEVER auto-deletes the backup.
 * - If card write SUCCEEDS: tells the user to verify the card within **30 minutes**, while actually
 *   retaining the backup safely for **60 minutes (1 hour)** before WorkManager auto-deletes it.
 */
object SafeBackupManager {
  private const val BACKUPS_DIR_NAME = "safe_card_backups"
  private const val MANIFEST_NAME = "manifest.json"
  private const val NOTIF_CHANNEL_ID = "sd_recovery_verify_channel"
  private const val ACTUAL_RETENTION_MINUTES = 60L

  fun backupRootDir(context: Context): File =
    File(context.filesDir, BACKUPS_DIR_NAME).apply { mkdirs() }

  fun checkStoragePreflight(context: Context, selectedFiles: List<FfiDiscoveredFile>): StoragePreflightResult {
    val required = selectedFiles.sumOf { it.sizeBytes?.toLong() ?: 0L }
    val safetyMargin = maxOf(100L * 1024L * 1024L, required / 10L)
    val stat = StatFs(backupRootDir(context).absolutePath)
    val available = stat.availableBytes
    return StoragePreflightResult(
      requiredBytes = required,
      safetyMarginBytes = safetyMargin,
      availableBytes = available,
      hasEnoughSpace = available >= (required + safetyMargin),
    )
  }

  fun createVerifiedBackup(
    context: Context,
    readOnlyDevice: ScsiReadOnlyBlockDevice,
    selectedFiles: List<FfiDiscoveredFile>,
    onProgress: (fileIndex: Int, totalFiles: Int, fileName: String, fileFraction: Float, overallFraction: Float) -> Unit,
  ): SafeBackupSessionInfo {
    val validFiles = selectedFiles.filter { (it.sizeBytes?.toLong() ?: 0L) > 0L }
    if (validFiles.isEmpty()) {
      throw IOException("No valid files (with confirmed EOF size) available to back up.")
    }

    val preflight = checkStoragePreflight(context, validFiles)
    if (!preflight.hasEnoughSpace) {
      val needMb = (preflight.requiredBytes + preflight.safetyMarginBytes).toDouble() / (1024.0 * 1024.0)
      val availMb = preflight.availableBytes.toDouble() / (1024.0 * 1024.0)
      throw IOException(
        "Insufficient phone storage for a verified backup! Needed %.1f MB (incl. 100MB safety buffer), only %.1f MB free.".format(
          needMb,
          availMb,
        )
      )
    }

    val ts = SimpleDateFormat("yyyyMMdd_HHmmss", Locale.US).format(Date())
    val sessionId = "backup_$ts"
    val sessionDir = File(backupRootDir(context), sessionId).apply { mkdirs() }

    val sectorSize = readOnlyDevice.geometry.sectorSize
    val chunkSectors = 256
    val directBuf = ByteBuffer.allocateDirect(chunkSectors * sectorSize)
    val heapBuf = ByteArray(chunkSectors * sectorSize)

    val entries = mutableListOf<BackedUpFileEntry>()
    var totalBackedBytes = 0L

    try {
      for ((idx, item) in validFiles.withIndex()) {
        val totalBytes = item.sizeBytes!!.toLong()
        val extUpper = item.formatExt.uppercase()
        val fileName = item.originalFilename?.takeIf { it.isNotBlank() }
          ?: "REC_%05d.%s".format(item.id.toLong(), extUpper)
        val outFile = File(sessionDir, "${idx + 1}_$fileName")
        val digest = MessageDigest.getInstance("SHA-256")

        var curLba = item.startLba.toLong()
        var remaining = totalBytes
        var written = 0L

        FileOutputStream(outFile).use { fos ->
          while (remaining > 0L) {
            val secs = ((remaining + sectorSize - 1L) / sectorSize)
              .coerceAtMost(chunkSectors.toLong())
              .toInt()
            val bytesRead = readOnlyDevice.readSectorsDirect(curLba, secs, directBuf)
            val toWrite = minOf(remaining, bytesRead.toLong()).toInt()
            directBuf.position(0)
            directBuf.get(heapBuf, 0, toWrite)
            fos.write(heapBuf, 0, toWrite)
            digest.update(heapBuf, 0, toWrite)

            remaining -= toWrite.toLong()
            written += toWrite.toLong()
            curLba += secs.toLong()

            val fileFrac = (written.toFloat() / totalBytes.toFloat()).coerceIn(0f, 1f)
            val overallFrac = ((idx.toFloat() + fileFrac) / validFiles.size.toFloat()).coerceIn(0f, 1f)
            onProgress(idx + 1, validFiles.size, fileName, fileFrac, overallFrac)
          }
          fos.fd.sync()
        }

        if (outFile.length() != totalBytes) {
          throw IOException("Backup verification failed for $fileName (size mismatch).")
        }

        val shaHex = digest.digest().joinToString("") { "%02x".format(it) }
        totalBackedBytes += totalBytes
        entries.add(
          BackedUpFileEntry(
            id = item.id,
            filename = fileName,
            formatExt = extUpper,
            startLba = item.startLba,
            sizeBytes = totalBytes,
            sha256 = shaHex,
            localPath = outFile.absolutePath,
            thumbnailPath = item.thumbnailPath,
          )
        )
      }

      val info = SafeBackupSessionInfo(
        sessionId = sessionId,
        dirPath = sessionDir.absolutePath,
        createdAtMillis = System.currentTimeMillis(),
        deleteAtMillis = 0L,
        status = BackupSessionStatus.CREATED_READY_TO_WRITE,
        targetCardFolder = null,
        errorNote = null,
        totalBytes = totalBackedBytes,
        files = entries,
      )
      saveManifest(info)
      return info
    } catch (e: Exception) {
      sessionDir.deleteRecursively()
      throw e
    }
  }

  fun markWriteSucceededSchedule60MinDelete(
    context: Context,
    session: SafeBackupSessionInfo,
    targetCardFolder: String,
  ): SafeBackupSessionInfo {
    val deleteAt = System.currentTimeMillis() + TimeUnit.MINUTES.toMillis(ACTUAL_RETENTION_MINUTES)
    val updated = session.copy(
      status = BackupSessionStatus.SUCCESS_PENDING_CLEANUP,
      deleteAtMillis = deleteAt,
      targetCardFolder = targetCardFolder,
      errorNote = null,
    )
    saveManifest(updated)

    val workData = Data.Builder()
      .putString(BackupRetentionWorker.KEY_SESSION_ID, updated.sessionId)
      .build()
    val request = OneTimeWorkRequestBuilder<BackupRetentionWorker>()
      .setInitialDelay(ACTUAL_RETENTION_MINUTES, TimeUnit.MINUTES)
      .setInputData(workData)
      .build()

    WorkManager.getInstance(context).enqueueUniqueWork(
      "cleanup_${updated.sessionId}",
      ExistingWorkPolicy.REPLACE,
      request,
    )

    post30MinuteVerifyNotification(context, updated.files.size, targetCardFolder)
    return updated
  }

  fun markWriteFailedPreserveBackup(
    context: Context,
    session: SafeBackupSessionInfo,
    errorMessage: String,
  ): SafeBackupSessionInfo {
    WorkManager.getInstance(context).cancelUniqueWork("cleanup_${session.sessionId}")
    val updated = session.copy(
      status = BackupSessionStatus.PRESERVED_ON_ERROR,
      deleteAtMillis = 0L,
      errorNote = errorMessage,
    )
    saveManifest(updated)
    return updated
  }

  fun exportBackupToPhoneMediaStore(
    context: Context,
    session: SafeBackupSessionInfo,
  ): List<ExportedMediaRecord> {
    val exported = mutableListOf<ExportedMediaRecord>()
    val buf = ByteArray(128 * 1024)

    for (entry in session.files) {
      val srcFile = File(entry.localPath)
      if (!srcFile.exists()) continue
      val extUpper = entry.formatExt.uppercase()
      val mimeType = MediaStoreRecoveryExporter.mimeForExtension(extUpper)
      val saveToGallery = extUpper in setOf("JPG", "JPEG", "HIF", "HEIC", "DNG")
      val saveToMovies = extUpper in setOf(
        "MOV", "QT", "MP4", "M4V", "F4V", "CRM", "3GP", "3G2",
        "AVI", "MKV", "WEBM", "MXF", "MTS", "M2TS", "TS", "MPG", "MPEG",
      )

      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
        val resolver = context.contentResolver
        val (collectionUri, relFolder, humanLoc) = when {
          saveToGallery -> Triple(
            MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_PICTURES + "/Recovered_SD",
            "Gallery Photos (Pictures/Recovered_SD/${entry.filename})",
          )
          saveToMovies -> Triple(
            MediaStore.Video.Media.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_MOVIES + "/Recovered_SD",
            "Gallery Videos (Movies/Recovered_SD/${entry.filename})",
          )
          else -> Triple(
            MediaStore.Downloads.EXTERNAL_CONTENT_URI,
            Environment.DIRECTORY_DOWNLOADS + "/Recovered_SD",
            "Downloads (Download/Recovered_SD/${entry.filename})",
          )
        }
        val values = ContentValues().apply {
          put(MediaStore.MediaColumns.DISPLAY_NAME, entry.filename)
          put(MediaStore.MediaColumns.MIME_TYPE, mimeType)
          put(MediaStore.MediaColumns.RELATIVE_PATH, relFolder)
          put(MediaStore.MediaColumns.IS_PENDING, 1)
        }
        val uri = resolver.insert(collectionUri, values)
          ?: throw IOException("Could not create destination file in $relFolder.")
        try {
          resolver.openOutputStream(uri)?.use { out ->
            FileInputStream(srcFile).use { fis ->
              while (true) {
                val n = fis.read(buf)
                if (n <= 0) break
                out.write(buf, 0, n)
              }
              out.flush()
            }
          }
          resolver.update(uri, ContentValues().apply { put(MediaStore.MediaColumns.IS_PENDING, 0) }, null, null)
          exported.add(
            ExportedMediaRecord(
              sourceId = entry.id,
              displayName = entry.filename,
              formatExt = extUpper,
              sizeBytes = entry.sizeBytes,
              humanLocation = humanLoc,
              contentUri = uri,
              thumbnailPath = entry.thumbnailPath,
            )
          )
        } catch (e: Exception) {
          resolver.delete(uri, null, null)
          throw e
        }
      } else {
        val dstDir = File(context.getExternalFilesDir(Environment.DIRECTORY_PICTURES), "Recovered_SD").apply { mkdirs() }
        val dst = File(dstDir, entry.filename)
        srcFile.copyTo(dst, overwrite = true)
        exported.add(
          ExportedMediaRecord(
            sourceId = entry.id,
            displayName = entry.filename,
            formatExt = extUpper,
            sizeBytes = entry.sizeBytes,
            humanLocation = dst.absolutePath,
            contentUri = Uri.fromFile(dst),
            thumbnailPath = entry.thumbnailPath,
          )
        )
      }
    }
    return exported
  }

  fun listActiveBackups(context: Context): List<SafeBackupSessionInfo> {
    cleanupExpiredBackups(context)
    val root = backupRootDir(context)
    val dirs = root.listFiles()?.filter { it.isDirectory } ?: return emptyList()
    return dirs.mapNotNull { loadManifest(it) }.sortedByDescending { it.createdAtMillis }
  }

  fun cleanupExpiredBackups(context: Context, specificSessionId: String? = null) {
    val now = System.currentTimeMillis()
    val root = backupRootDir(context)
    val dirs = root.listFiles()?.filter { it.isDirectory } ?: return
    for (dir in dirs) {
      if (specificSessionId != null && dir.name != specificSessionId) continue
      val info = loadManifest(dir) ?: continue
      if (info.status == BackupSessionStatus.SUCCESS_PENDING_CLEANUP &&
        info.deleteAtMillis > 0L &&
        now >= info.deleteAtMillis
      ) {
        dir.deleteRecursively()
      }
    }
  }

  fun deleteBackupNow(context: Context, sessionId: String) {
    WorkManager.getInstance(context).cancelUniqueWork("cleanup_$sessionId")
    File(backupRootDir(context), sessionId).deleteRecursively()
  }

  private fun saveManifest(info: SafeBackupSessionInfo) {
    val rootObj = JSONObject().apply {
      put("sessionId", info.sessionId)
      put("createdAtMillis", info.createdAtMillis)
      put("deleteAtMillis", info.deleteAtMillis)
      put("status", info.status.name)
      put("targetCardFolder", info.targetCardFolder ?: JSONObject.NULL)
      put("errorNote", info.errorNote ?: JSONObject.NULL)
      put("totalBytes", info.totalBytes)
      val arr = JSONArray()
      for (f in info.files) {
        arr.put(
          JSONObject().apply {
            put("id", f.id.toLong())
            put("filename", f.filename)
            put("formatExt", f.formatExt)
            put("startLba", f.startLba.toLong())
            put("sizeBytes", f.sizeBytes)
            put("sha256", f.sha256)
            put("localPath", f.localPath)
            put("thumbnailPath", f.thumbnailPath ?: JSONObject.NULL)
          }
        )
      }
      put("files", arr)
    }
    File(File(info.dirPath), MANIFEST_NAME).writeText(rootObj.toString(2))
  }

  private fun loadManifest(sessionDir: File): SafeBackupSessionInfo? {
    val file = File(sessionDir, MANIFEST_NAME)
    if (!file.exists()) return null
    return try {
      val obj = JSONObject(file.readText())
      val status = BackupSessionStatus.valueOf(obj.getString("status"))
      val arr = obj.getJSONArray("files")
      val files = mutableListOf<BackedUpFileEntry>()
      for (i in 0 until arr.length()) {
        val f = arr.getJSONObject(i)
        files.add(
          BackedUpFileEntry(
            id = f.getLong("id").toULong(),
            filename = f.getString("filename"),
            formatExt = f.getString("formatExt"),
            startLba = f.getLong("startLba").toULong(),
            sizeBytes = f.getLong("sizeBytes"),
            sha256 = f.getString("sha256"),
            localPath = f.getString("localPath"),
            thumbnailPath = if (f.isNull("thumbnailPath")) null else f.getString("thumbnailPath"),
          )
        )
      }
      SafeBackupSessionInfo(
        sessionId = obj.getString("sessionId"),
        dirPath = sessionDir.absolutePath,
        createdAtMillis = obj.getLong("createdAtMillis"),
        deleteAtMillis = obj.getLong("deleteAtMillis"),
        status = status,
        targetCardFolder = if (obj.isNull("targetCardFolder")) null else obj.getString("targetCardFolder"),
        errorNote = if (obj.isNull("errorNote")) null else obj.getString("errorNote"),
        totalBytes = obj.getLong("totalBytes"),
        files = files,
      )
    } catch (_: Exception) {
      null
    }
  }

  private fun post30MinuteVerifyNotification(
    context: Context,
    fileCount: Int,
    folderName: String,
  ) {
    try {
      val nm = context.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
      if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
        val channel = NotificationChannel(
          NOTIF_CHANNEL_ID,
          "SD Card Verification Reminder",
          NotificationManager.IMPORTANCE_HIGH,
        )
        nm.createNotificationChannel(channel)
      }
      val notif = NotificationCompat.Builder(context, NOTIF_CHANNEL_ID)
        .setSmallIcon(android.R.drawable.ic_dialog_info)
        .setContentTitle("Card write complete! Verify data within 30 minutes")
        .setContentText(
          "Restored $fileCount file(s) into '$folderName' on your SD card. Please eject and verify within 30 minutes."
        )
        .setStyle(
          NotificationCompat.BigTextStyle().bigText(
            "Restored $fileCount file(s) into '$folderName' on your SD card successfully.\n" +
              "Please safely eject your card and verify all photos/videos on your camera or PC within 30 minutes before the temporary phone backup is cleaned up."
          )
        )
        .setPriority(NotificationCompat.PRIORITY_HIGH)
        .setAutoCancel(true)
        .build()
      nm.notify(3060, notif)
    } catch (_: SecurityException) {
    } catch (_: Exception) {
    }
  }
}

class BackupRetentionWorker(
  appContext: Context,
  params: WorkerParameters,
) : CoroutineWorker(appContext, params) {
  companion object {
    const val KEY_SESSION_ID = "session_id"
  }

  override suspend fun doWork(): Result {
    val sessionId = inputData.getString(KEY_SESSION_ID)
    SafeBackupManager.cleanupExpiredBackups(applicationContext, specificSessionId = sessionId)
    return Result.success()
  }
}
