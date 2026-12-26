package com.recovery.sdcard.usb

import org.junit.Assert.assertEquals
import org.junit.Test

class ScsiReadOnlySafetyTest {
  @Test
  fun verifyGeometryCapacityCalculationSupportsLargeCards() {
    // 128 GB SDXC card (~250,000,000 sectors * 512 bytes) must not overflow 32-bit Int
    val geom = ScsiDriveGeometry(
      vendor = "GENERIC",
      product = "USB3.0 CRW-SD",
      revision = "1.00",
      totalSectors = 250_000_000L,
      sectorSize = 512,
    )
    assertEquals(128_000_000_000L, geom.capacityBytes)
  }
}
