package com.recovery.sdcard.usb

import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import java.io.Closeable
import java.io.File
import java.io.FileInputStream
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicInteger
import uniffi.recovery_ffi.FfiDirectWritePlan

/**
 * Explicitly gated USB Mass Storage BOT + SCSI **Read/Write** block device.
 *
 * Kept strictly separate from [ScsiReadOnlyBlockDevice] so scanning and backup reading remain
 * 100% Read-Only, and SCSI `WRITE(10)` / `WRITE(16)` / `SYNCHRONIZE CACHE(10)` can ONLY run
 * when the user explicitly confirms Direct Card Recovery or Clean-and-Rewrite from Backup.
 */
class ScsiWritableBlockDevice private constructor(
  private val candidate: MassStorageCandidate,
  private val connection: UsbDeviceConnection,
) : Closeable {

  private val tagCounter = AtomicInteger(1000)
  private val cbwArray = ByteArray(31)
  private val cswArray = ByteArray(13)
  private var closed = false

  lateinit var geometry: ScsiDriveGeometry
    private set

  companion object {
    private const val CBW_SIGNATURE = 0x43425355
    private const val CSW_SIGNATURE = 0x53425355
    private const val CBW_FLAG_DATA_IN: Byte = 0x80.toByte()
    private const val CBW_FLAG_DATA_OUT: Byte = 0x00
    private const val USB_TIMEOUT_MS = 10000

    private const val SCSI_TEST_UNIT_READY: Byte = 0x00
    private const val SCSI_REQUEST_SENSE: Byte = 0x03
    private const val SCSI_INQUIRY: Byte = 0x12
    private const val SCSI_READ_CAPACITY_10: Byte = 0x25
    private const val SCSI_READ_10: Byte = 0x28
    private const val SCSI_WRITE_10: Byte = 0x2A
    private const val SCSI_SYNC_CACHE_10: Byte = 0x35
    private const val SCSI_READ_16: Byte = 0x88.toByte()
    private const val SCSI_WRITE_16: Byte = 0x8A.toByte()
    private const val SCSI_SERVICE_ACTION_IN_16: Byte = 0x9E.toByte()

    fun openForAuthorizedWrite(
      usbManager: UsbManager,
      candidate: MassStorageCandidate,
    ): ScsiWritableBlockDevice {
      val conn = usbManager.openDevice(candidate.device)
        ?: throw IOException("Could not open USB connection to card reader.")
      if (!conn.claimInterface(candidate.usbInterface, true)) {
        conn.close()
        throw IOException("Could not claim USB interface to write to SD card.")
      }
      val dev = ScsiWritableBlockDevice(candidate, conn)
      try {
        dev.initializeSession()
        return dev
      } catch (e: Exception) {
        dev.close()
        throw e
      }
    }
  }

  private fun initializeSession() {
    val inquiryBuf = ByteArray(36)
    executeDataIn(byteArrayOf(SCSI_INQUIRY, 0, 0, 0, 36, 0), inquiryBuf, 36)
    val vendor = String(inquiryBuf, 8, 8, Charsets.US_ASCII).trim()
    val product = String(inquiryBuf, 16, 16, Charsets.US_ASCII).trim()
    val revision = String(inquiryBuf, 32, 4, Charsets.US_ASCII).trim()

    var ready = false
    for (attempt in 0 until 5) {
      val st = sendCbwDataIn(byteArrayOf(SCSI_TEST_UNIT_READY, 0, 0, 0, 0, 0), null, 0)
      if (st == 0) {
        ready = true
        break
      }
      requestSenseInfo()
      Thread.sleep(120)
    }
    if (!ready) {
      throw IOException("SD card is not ready for writing.")
    }

    val cap10 = ByteArray(8)
    executeDataIn(ByteArray(10).apply { this[0] = SCSI_READ_CAPACITY_10 }, cap10, 8)
    val bb10 = ByteBuffer.wrap(cap10).order(ByteOrder.BIG_ENDIAN)
    val maxLba32 = bb10.int.toLong() and 0xFFFF_FFFFL
    val blockLen32 = bb10.int

    geometry = if (maxLba32 == 0xFFFF_FFFFL) {
      val cap16 = ByteArray(32)
      val cdb16 = ByteArray(16).apply {
        this[0] = SCSI_SERVICE_ACTION_IN_16
        this[1] = 0x10
        this[13] = 32
      }
      executeDataIn(cdb16, cap16, 32)
      val bb16 = ByteBuffer.wrap(cap16).order(ByteOrder.BIG_ENDIAN)
      ScsiDriveGeometry(vendor, product, revision, bb16.long + 1L, bb16.int.coerceAtLeast(512))
    } else {
      ScsiDriveGeometry(vendor, product, revision, maxLba32 + 1L, blockLen32.coerceAtLeast(512))
    }
  }

  @Synchronized
  fun readSectorsBytes(startLba: Long, sectorCount: Int): ByteArray {
    check(!closed) { "USB device is closed." }
    val secSize = geometry.sectorSize
    val result = ByteArray(sectorCount * secSize)
    val maxBurst = 128 // 64 KB per burst for broad reader compatibility
    var done = 0
    while (done < sectorCount) {
      val step = minOf(maxBurst, sectorCount - done)
      val bytes = step * secSize
      val cdb = buildReadWriteCdb(isWrite = false, lba = startLba + done, sectorCount = step)
      val chunk = ByteArray(bytes)
      executeDataIn(cdb, chunk, bytes)
      chunk.copyInto(result, destinationOffset = done * secSize)
      done += step
    }
    return result
  }

  @Synchronized
  fun writeSectorsBytes(startLba: Long, data: ByteArray) {
    check(!closed) { "USB device is closed." }
    val secSize = geometry.sectorSize
    val alignedBytes = ((data.size + secSize - 1) / secSize) * secSize
    val padded = if (alignedBytes == data.size) data else data.copyOf(alignedBytes)
    val totalSectors = padded.size / secSize
    val maxBurst = 128 // 64 KB per SCSI WRITE(10) burst

    var done = 0
    while (done < totalSectors) {
      val step = minOf(maxBurst, totalSectors - done)
      val byteOffset = done * secSize
      val byteLen = step * secSize
      val cdb = buildReadWriteCdb(isWrite = true, lba = startLba + done, sectorCount = step)
      val tag = sendCbw(cdb, byteLen, isDataIn = false)

      var sentTotal = 0
      while (sentTotal < byteLen) {
        val written = connection.bulkTransfer(
          candidate.endpointOut,
          padded,
          byteOffset + sentTotal,
          byteLen - sentTotal,
          USB_TIMEOUT_MS,
        )
        if (written <= 0) {
          throw IOException("USB Bulk-OUT write failed at LBA ${startLba + done} (written=$written).")
        }
        sentTotal += written
      }

      val cswStatus = readAndVerifyCsw(tag)
      if (cswStatus != 0) {
        val sense = requestSenseInfo()
        if (sense.first == 0x07) {
          throw IOException("SD card physical write-protect lock switch is ON! Unlock the switch on the SD card and try again.")
        }
        throw IOException("SCSI WRITE error at LBA ${startLba + done} (CSW=$cswStatus, ${sense.second}).")
      }
      done += step
    }
  }

  @Synchronized
  fun synchronizeCache() {
    check(!closed)
    val cdb = ByteArray(10).apply { this[0] = SCSI_SYNC_CACHE_10 }
    val status = sendCbwDataIn(cdb, null, 0)
    if (status != 0) {
      // Many simple SD card readers don't implement SYNCHRONIZE CACHE (Sense Key 0x05 Illegal Request)
      // because writes are already write-through to NAND. Ignore 0x05 safely.
      val sense = requestSenseInfo()
      if (sense.first != 0x05 && sense.first != 0x00) {
        throw IOException("SYNCHRONIZE CACHE error (${sense.second}).")
      }
    }
  }

  /**
   * Executes a Rust-verified [FfiDirectWritePlan] in strict atomic commit order:
   * 1. Copy any unaligned files (`copyOps`)
   * 2. Stream any clean-rewrite backup files (`filePlacements`) from phone storage
   * 3. Commit metadata patches (`sectorPatches`: Directory -> Bitmap/FAT -> Root Dir LAST)
   * 4. `SYNCHRONIZE CACHE(10)`
   * 5. Read-back verification of `verifyLba`
   */
  fun executePlan(
    plan: FfiDirectWritePlan,
    backupFilesById: Map<ULong, File> = emptyMap(),
    onProgress: (fraction: Float, stepMessage: String) -> Unit,
  ) {
    val secSize = geometry.sectorSize
    val totalSteps = (plan.copyOps.size + plan.filePlacements.size + plan.sectorPatches.size + 2).coerceAtLeast(1)
    var completedSteps = 0

    // 1. Copy unaligned files if any
    for (op in plan.copyOps) {
      val totalSecs = ((op.byteLen.toLong() + secSize - 1L) / secSize).toInt()
      var copied = 0
      val burst = 128
      while (copied < totalSecs) {
        val step = minOf(burst, totalSecs - copied)
        val buf = readSectorsBytes(op.srcLba.toLong() + copied, step)
        writeSectorsBytes(op.dstLba.toLong() + copied, buf)
        copied += step
      }
      completedSteps++
      onProgress(completedSteps.toFloat() / totalSteps, "Aligning cluster-unaligned file data...")
    }

    // 2. Stream backed-up files from phone storage onto clean card placements (Option 2B: Clean + Rewrite)
    val transferBuf = ByteArray(128 * secSize) // 64 KB streaming buffer
    for ((idx, placement) in plan.filePlacements.withIndex()) {
      val srcFile = backupFilesById[placement.id]
        ?: throw IOException("Backup file '${placement.filename}' not found on phone.")
      var curLba = placement.dstLba.toLong()
      var writtenBytes = 0L
      val totalBytes = placement.sizeBytes.toLong()

      FileInputStream(srcFile).use { fis ->
        while (writtenBytes < totalBytes) {
          val toRead = minOf(transferBuf.size.toLong(), totalBytes - writtenBytes).toInt()
          var filled = 0
          while (filled < toRead) {
            val n = fis.read(transferBuf, filled, toRead - filled)
            if (n <= 0) throw IOException("Backup file '${placement.filename}' is truncated.")
            filled += n
          }
          val chunkToWrite = if (filled == transferBuf.size) transferBuf else transferBuf.copyOf(filled)
          writeSectorsBytes(curLba, chunkToWrite)
          val secsWritten = (filled + secSize - 1) / secSize
          curLba += secsWritten.toLong()
          writtenBytes += filled.toLong()
        }
      }
      completedSteps++
      onProgress(
        completedSteps.toFloat() / totalSteps,
        "Writing backed-up file (${idx + 1}/${plan.filePlacements.size}): ${placement.filename}",
      )
    }

    // 3. Commit filesystem metadata patches in atomic order (Dir -> Bitmap/FAT -> Root Dir LAST)
    for (patch in plan.sectorPatches) {
      writeSectorsBytes(patch.startLba.toLong(), patch.data)
      completedSteps++
      onProgress(completedSteps.toFloat() / totalSteps, patch.description)
    }

    // 4. Flush NAND cache
    synchronizeCache()
    completedSteps++
    onProgress(completedSteps.toFloat() / totalSteps, "Flushing card cache & verifying read-back...")

    // 5. Read-back verification
    val readBack = readSectorsBytes(plan.verifyLba.toLong(), 1)
    val expected = plan.verifyExpectedFirst32b
    val checkLen = minOf(expected.size, readBack.size)
    for (i in 0 until checkLen) {
      if (readBack[i] != expected[i]) {
        throw IOException("Read-back verification failed at LBA ${plan.verifyLba} — card did not persist written data!")
      }
    }
    onProgress(1f, "Write & read-back verification succeeded!")
  }

  private fun buildReadWriteCdb(isWrite: Boolean, lba: Long, sectorCount: Int): ByteArray {
    return if (lba <= 0xFFFF_FFFFL && sectorCount <= 0xFFFF) {
      ByteArray(10).apply {
        this[0] = if (isWrite) SCSI_WRITE_10 else SCSI_READ_10
        this[2] = ((lba ushr 24) and 0xFF).toByte()
        this[3] = ((lba ushr 16) and 0xFF).toByte()
        this[4] = ((lba ushr 8) and 0xFF).toByte()
        this[5] = (lba and 0xFF).toByte()
        this[7] = ((sectorCount ushr 8) and 0xFF).toByte()
        this[8] = (sectorCount and 0xFF).toByte()
      }
    } else {
      ByteArray(16).apply {
        this[0] = if (isWrite) SCSI_WRITE_16 else SCSI_READ_16
        for (b in 0..7) {
          this[2 + b] = ((lba ushr ((7 - b) * 8)) and 0xFF).toByte()
        }
        this[10] = ((sectorCount ushr 24) and 0xFF).toByte()
        this[11] = ((sectorCount ushr 16) and 0xFF).toByte()
        this[12] = ((sectorCount ushr 8) and 0xFF).toByte()
        this[13] = (sectorCount and 0xFF).toByte()
      }
    }
  }

  private fun executeDataIn(cdb: ByteArray, dest: ByteArray, expectedBytes: Int) {
    val st = sendCbwDataIn(cdb, dest, expectedBytes)
    if (st != 0) {
      val sense = requestSenseInfo()
      throw IOException("SCSI command 0x%02X failed (CSW=$st, ${sense.second})".format(cdb[0]))
    }
  }

  private fun sendCbwDataIn(cdb: ByteArray, dest: ByteArray?, expectedBytes: Int): Int {
    val tag = sendCbw(cdb, expectedBytes, isDataIn = expectedBytes > 0)
    if (expectedBytes > 0 && dest != null) {
      var off = 0
      while (off < expectedBytes) {
        val n = connection.bulkTransfer(
          candidate.endpointIn,
          dest,
          off,
          expectedBytes - off,
          USB_TIMEOUT_MS,
        )
        if (n <= 0) throw IOException("Bulk-IN read error (n=$n)")
        off += n
      }
    }
    return readAndVerifyCsw(tag)
  }

  private fun sendCbw(cdb: ByteArray, transferLength: Int, isDataIn: Boolean): Int {
    val tag = tagCounter.getAndIncrement()
    cbwArray.fill(0)
    ByteBuffer.wrap(cbwArray).order(ByteOrder.LITTLE_ENDIAN).apply {
      putInt(CBW_SIGNATURE)
      putInt(tag)
      putInt(transferLength)
      put(if (isDataIn) CBW_FLAG_DATA_IN else CBW_FLAG_DATA_OUT)
      put(0.toByte())
      put(cdb.size.toByte())
      put(cdb)
    }
    val sent = connection.bulkTransfer(candidate.endpointOut, cbwArray, 31, USB_TIMEOUT_MS)
    if (sent != 31) {
      throw IOException("Failed to send 31-byte SCSI CBW (sent=$sent).")
    }
    return tag
  }

  private fun readAndVerifyCsw(expectedTag: Int): Int {
    cswArray.fill(0)
    val read = connection.bulkTransfer(candidate.endpointIn, cswArray, 13, USB_TIMEOUT_MS)
    if (read != 13) throw IOException("Incomplete 13-byte CSW (read=$read).")
    val bb = ByteBuffer.wrap(cswArray).order(ByteOrder.LITTLE_ENDIAN)
    val sig = bb.int
    val tag = bb.int
    bb.int
    val status = bb.get().toInt() and 0xFF
    if (sig != CSW_SIGNATURE || tag != expectedTag) {
      throw IOException("Invalid CSW signature/tag.")
    }
    return status
  }

  private fun requestSenseInfo(): Pair<Int, String> {
    return try {
      val sense = ByteArray(18)
      val st = sendCbwDataIn(byteArrayOf(SCSI_REQUEST_SENSE, 0, 0, 0, 18, 0), sense, 18)
      if (st == 0) {
        val key = sense[2].toInt() and 0x0F
        val asc = sense[12].toInt() and 0xFF
        val ascq = sense[13].toInt() and 0xFF
        key to "Sense Key=0x%02X ASC=0x%02X ASCQ=0x%02X".format(key, asc, ascq)
      } else {
        -1 to "CSW=$st"
      }
    } catch (_: Exception) {
      -1 to "Sense unavailable"
    }
  }

  @Synchronized
  override fun close() {
    if (!closed) {
      closed = true
      try {
        connection.releaseInterface(candidate.usbInterface)
      } catch (_: Exception) {
      }
      try {
        connection.close()
      } catch (_: Exception) {
      }
    }
  }
}
