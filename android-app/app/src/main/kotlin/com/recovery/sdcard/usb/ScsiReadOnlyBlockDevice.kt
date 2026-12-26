package com.recovery.sdcard.usb

import android.hardware.usb.UsbDeviceConnection
import android.hardware.usb.UsbManager
import android.hardware.usb.UsbRequest
import java.io.Closeable
import java.io.IOException
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.atomic.AtomicInteger

data class ScsiDriveGeometry(
  val vendor: String,
  val product: String,
  val revision: String,
  val totalSectors: Long,
  val sectorSize: Int,
) {
  val capacityBytes: Long
    get() = totalSectors * sectorSize.toLong()
}

/**
 * 100% Hardware Read-Only USB Bulk-Only Transport (BOT) + SCSI Block Reader.
 *
 * SAFETY INVARIANT:
 * - Only READ / STATUS opcodes (`TEST UNIT READY`, `REQUEST SENSE`, `INQUIRY`, `READ CAPACITY(10/16)`, `READ(10/16)`)
 *   exist in this class.
 * - Every data-bearing Command Block Wrapper (CBW) enforces `bmCBWFlags = 0x80` (Device-to-Host `DATA-IN`).
 * - Claims the USB interface with `force = true` to detach the Android kernel mass-storage driver (`vold`),
 *   preventing Android OS from mounting the SD card or writing `Android/data` and `.Trash` folders.
 */
class ScsiReadOnlyBlockDevice private constructor(
  private val candidate: MassStorageCandidate,
  private val connection: UsbDeviceConnection,
) : Closeable {

  private val tagCounter = AtomicInteger(1)
  private val cbwArray = ByteArray(31)
  private val cswArray = ByteArray(13)
  private var closed = false

  lateinit var geometry: ScsiDriveGeometry
    private set

  companion object {
    private const val CBW_SIGNATURE = 0x43425355 // "USBC" little-endian
    private const val CSW_SIGNATURE = 0x53425355 // "USBS" little-endian
    private const val CBW_FLAG_DATA_IN: Byte = 0x80.toByte()
    private const val USB_TIMEOUT_MS = 5000

    // Strictly Read-Only SCSI Opcodes
    private const val SCSI_TEST_UNIT_READY: Byte = 0x00
    private const val SCSI_REQUEST_SENSE: Byte = 0x03
    private const val SCSI_INQUIRY: Byte = 0x12
    private const val SCSI_READ_CAPACITY_10: Byte = 0x25
    private const val SCSI_SERVICE_ACTION_IN_16: Byte = 0x9E.toByte()
    private const val SCSI_READ_10: Byte = 0x28
    private const val SCSI_READ_16: Byte = 0x88.toByte()

    fun openReadOnly(usbManager: UsbManager, candidate: MassStorageCandidate): ScsiReadOnlyBlockDevice {
      val conn = usbManager.openDevice(candidate.device)
        ?: throw IOException("Could not open USB connection to card reader (check OTG permission).")
      // force = true detaches kernel driver so Android OS cannot mount or write folders onto the SD card
      if (!conn.claimInterface(candidate.usbInterface, true)) {
        conn.close()
        throw IOException("Could not claim exclusive USB interface on card reader.")
      }
      val dev = ScsiReadOnlyBlockDevice(candidate, conn)
      try {
        dev.initializeReadOnlySession()
        return dev
      } catch (e: Exception) {
        dev.close()
        throw e
      }
    }
  }

  private fun initializeReadOnlySession() {
    // 1. INQUIRY (36 bytes)
    val inquiryBuf = ByteArray(36)
    executeScsiDataIn(
      cdb = byteArrayOf(SCSI_INQUIRY, 0, 0, 0, 36, 0),
      destArray = inquiryBuf,
      expectedBytes = 36,
    )
    val vendor = String(inquiryBuf, 8, 8, Charsets.US_ASCII).trim()
    val product = String(inquiryBuf, 16, 16, Charsets.US_ASCII).trim()
    val revision = String(inquiryBuf, 32, 4, Charsets.US_ASCII).trim()

    // 2. Spin up / clear Unit Attention via TEST UNIT READY + REQUEST SENSE retry
    var ready = false
    var lastSense = ""
    for (attempt in 0 until 5) {
      val status = sendCbwAndReadSmallData(
        cdb = byteArrayOf(SCSI_TEST_UNIT_READY, 0, 0, 0, 0, 0),
        destArray = null,
        expectedBytes = 0,
      )
      if (status == 0) {
        ready = true
        break
      }
      lastSense = requestSenseHex()
      Thread.sleep(120)
    }
    if (!ready) {
      throw IOException("No SD card inserted or card not ready (Sense: $lastSense).")
    }

    // 3. READ CAPACITY(10) — fallback to READ CAPACITY(16) if card > 2TB (0xFFFFFFFF)
    val cap10 = ByteArray(8)
    executeScsiDataIn(
      cdb = ByteArray(10).apply { this[0] = SCSI_READ_CAPACITY_10 },
      destArray = cap10,
      expectedBytes = 8,
    )
    val bb10 = ByteBuffer.wrap(cap10).order(ByteOrder.BIG_ENDIAN)
    val maxLba32 = bb10.int.toLong() and 0xFFFF_FFFFL
    val blockLen32 = bb10.int

    if (maxLba32 == 0xFFFF_FFFFL) {
      val cap16 = ByteArray(32)
      val cdb16 = ByteArray(16).apply {
        this[0] = SCSI_SERVICE_ACTION_IN_16
        this[1] = 0x10 // READ CAPACITY(16) service action
        this[13] = 32
      }
      executeScsiDataIn(cdb16, cap16, 32)
      val bb16 = ByteBuffer.wrap(cap16).order(ByteOrder.BIG_ENDIAN)
      val maxLba64 = bb16.long
      val blockLen = bb16.int
      geometry = ScsiDriveGeometry(
        vendor = vendor,
        product = product,
        revision = revision,
        totalSectors = maxLba64 + 1L,
        sectorSize = blockLen.coerceAtLeast(512),
      )
    } else {
      geometry = ScsiDriveGeometry(
        vendor = vendor,
        product = product,
        revision = revision,
        totalSectors = maxLba32 + 1L,
        sectorSize = blockLen32.coerceAtLeast(512),
      )
    }
  }

  /**
   * Reads [sectorCount] sectors starting at [startLba] directly into [directDest] (`ByteBuffer.isDirect == true`)
   * using SCSI `READ(10)` (or `READ(16)` for >2TB LBAs) and Android async `UsbRequest` for high throughput.
   */
  @Synchronized
  fun readSectorsDirect(startLba: Long, sectorCount: Int, directDest: ByteBuffer): Int {
    check(!closed) { "USB device is closed." }
    require(directDest.isDirect) { "directDest must be a DirectByteBuffer for zero-copy reads." }
    require(sectorCount in 1..4096) { "Invalid sectorCount: $sectorCount" }

    val byteCount = sectorCount * geometry.sectorSize
    require(directDest.capacity() >= byteCount) {
      "DirectByteBuffer (${directDest.capacity()} B) is smaller than requested read ($byteCount B)."
    }

    // Prefer READ(10) whenever LBA fits in unsigned 32-bit for maximum compatibility with USB card readers
    val cdb: ByteArray =
      if (startLba <= 0xFFFF_FFFFL && sectorCount <= 0xFFFF) {
        ByteArray(10).apply {
          this[0] = SCSI_READ_10
          this[2] = ((startLba ushr 24) and 0xFF).toByte()
          this[3] = ((startLba ushr 16) and 0xFF).toByte()
          this[4] = ((startLba ushr 8) and 0xFF).toByte()
          this[5] = (startLba and 0xFF).toByte()
          this[7] = ((sectorCount ushr 8) and 0xFF).toByte()
          this[8] = (sectorCount and 0xFF).toByte()
        }
      } else {
        ByteArray(16).apply {
          this[0] = SCSI_READ_16
          for (b in 0..7) {
            this[2 + b] = ((startLba ushr ((7 - b) * 8)) and 0xFF).toByte()
          }
          this[10] = ((sectorCount ushr 24) and 0xFF).toByte()
          this[11] = ((sectorCount ushr 16) and 0xFF).toByte()
          this[12] = ((sectorCount ushr 8) and 0xFF).toByte()
          this[13] = (sectorCount and 0xFF).toByte()
        }
      }

    val tag = sendCbw(cdb, byteCount, isDataIn = true)

    directDest.clear()
    directDest.limit(byteCount)
    val usbReq = UsbRequest()
    try {
      if (!usbReq.initialize(connection, candidate.endpointIn)) {
        throw IOException("Could not initialize UsbRequest for Bulk-IN endpoint.")
      }
      @Suppress("DEPRECATION")
      if (!usbReq.queue(directDest, byteCount)) {
        throw IOException("UsbRequest.queue failed at LBA $startLba.")
      }
      val completed = connection.requestWait()
      if (completed != usbReq) {
        throw IOException("UsbRequest timeout or desync at LBA $startLba.")
      }
    } finally {
      usbReq.close()
    }

    val cswStatus = readAndVerifyCsw(tag)
    if (cswStatus != 0) {
      val sense = requestSenseHex()
      throw IOException("SCSI read error at LBA $startLba (CSW=$cswStatus, Sense=$sense).")
    }

    directDest.position(0)
    directDest.limit(byteCount)
    return byteCount
  }

  private fun executeScsiDataIn(cdb: ByteArray, destArray: ByteArray, expectedBytes: Int) {
    val status = sendCbwAndReadSmallData(cdb, destArray, expectedBytes)
    if (status != 0) {
      val sense = requestSenseHex()
      throw IOException("SCSI command 0x%02X failed (CSW=$status, Sense=$sense)".format(cdb[0]))
    }
  }

  private fun sendCbwAndReadSmallData(
    cdb: ByteArray,
    destArray: ByteArray?,
    expectedBytes: Int,
  ): Int {
    val tag = sendCbw(cdb, expectedBytes, isDataIn = expectedBytes > 0)
    if (expectedBytes > 0 && destArray != null) {
      var offset = 0
      while (offset < expectedBytes) {
        val read = connection.bulkTransfer(
          candidate.endpointIn,
          destArray,
          offset,
          expectedBytes - offset,
          USB_TIMEOUT_MS,
        )
        if (read <= 0) {
          throw IOException("Bulk-IN read error (read=$read).")
        }
        offset += read
      }
    }
    return readAndVerifyCsw(tag)
  }

  private fun sendCbw(cdb: ByteArray, transferLength: Int, isDataIn: Boolean): Int {
    require(cdb.size in 1..16)
    val tag = tagCounter.getAndIncrement()
    cbwArray.fill(0)
    ByteBuffer.wrap(cbwArray).order(ByteOrder.LITTLE_ENDIAN).apply {
      putInt(CBW_SIGNATURE)
      putInt(tag)
      putInt(transferLength)
      // Enforce Read-Only direction: never send DATA-OUT payload!
      put(if (isDataIn) CBW_FLAG_DATA_IN else 0.toByte())
      put(0.toByte()) // LUN 0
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
    if (read != 13) {
      throw IOException("Incomplete 13-byte SCSI CSW (read=$read).")
    }
    val bb = ByteBuffer.wrap(cswArray).order(ByteOrder.LITTLE_ENDIAN)
    val sig = bb.int
    val tag = bb.int
    bb.int // dCSWDataResidue
    val status = bb.get().toInt() and 0xFF
    if (sig != CSW_SIGNATURE || tag != expectedTag) {
      throw IOException("Invalid CSW signature or tag (sig=0x${sig.toString(16)}, tag=$tag vs $expectedTag).")
    }
    return status
  }

  private fun requestSenseHex(): String {
    return try {
      val sense = ByteArray(18)
      val status = sendCbwAndReadSmallData(
        cdb = byteArrayOf(SCSI_REQUEST_SENSE, 0, 0, 0, 18, 0),
        destArray = sense,
        expectedBytes = 18,
      )
      if (status == 0) {
        "Key=0x%02X ASC=0x%02X ASCQ=0x%02X".format(
          sense[2].toInt() and 0x0F,
          sense[12].toInt() and 0xFF,
          sense[13].toInt() and 0xFF,
        )
      } else {
        "CSW=$status"
      }
    } catch (_: Exception) {
      "unavailable"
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
