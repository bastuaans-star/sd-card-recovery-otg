package com.recovery.sdcard.bridge

import java.nio.ByteBuffer

/**
 * Thin Zero-Copy JNI bridge complementing UniFFI:
 * - UniFFI (`uniffi.recovery_ffi.*`) handles session lifecycle, structured boot reports, discovered files, and Fail-Safe alerts.
 * - [NativeZeroCopyBridge] passes pinned [ByteBuffer.allocateDirect] memory directly from USB BOT `UsbRequest`/`bulkTransfer`
 *   to Rust without allocating or copying `ByteArray` on the JVM heap.
 */
object NativeZeroCopyBridge {
  init {
    System.loadLibrary("recovery_ffi")
  }

  /**
   * Feeds `[0 .. validBytes)` of [directBuffer] into the active Rust `FfiScanSession`.
   *
   * @return `0` to continue scanning, `1` if Fail-Safe Guard halted immediately on an unsupported format,
   *         or `< 0` on error.
   */
  @JvmStatic
  external fun nativeFeedDirectBuffer(
    sessionHandle: Long,
    startLba: Long,
    directBuffer: ByteBuffer,
    validBytes: Int,
  ): Int

  /**
   * Formats a slice of [directBuffer] into a 16-byte Hex + ASCII dump without copying bytes to JVM heap.
   */
  @JvmStatic
  external fun nativeHexDumpDirectBuffer(
    directBuffer: ByteBuffer,
    byteOffsetInBuf: Int,
    maxBytes: Int,
    displayBaseAddr: Long,
  ): String
}
