# SD Card Recovery OTG (Android — No Root)

An offline Android app for recovering accidentally deleted or quick-formatted photos, RAW files, and videos from **camera SD cards** over a **USB-C OTG** card reader.

Built as **Project 1/100** in my *100 AI Projects* series — 100% free, offline, no ads, no subscriptions, and no root required.

> **Download the ready-to-install Android APK:**  
> [**Download SD-Card-Recovery-OTG-v0.2.0-EN.apk (Latest Release)**](https://github.com/bastuaans-star/sd-card-recovery-otg/releases/latest)

---

## Important Note: Camera SD Cards vs. Phones

- **Works best on:** SD / microSD cards deleted or **Quick Formatted inside a camera** (or PC), where the filesystem table is cleared while the underlying image/video clusters are still intact.
- **Does NOT work on:** Files deleted directly inside modern Android/iOS phones (or some newer cameras with full low-level erase) that issue hardware `SD ERASE` / `TRIM` commands, zeroing out the flash blocks.

---

## Key Features

- **100% Hardware Read-Only Mode (No Root):** Talks directly to the USB-C card reader via USB Mass Storage Bulk-Only Transport (BOT) and claims the USB interface exclusively so Android cannot auto-mount the card or write `Android/data` / `.Trash` folders over your lost data.
- **Rust Zero-Copy Core:** Uses UniFFI + JNI `DirectByteBuffer` (`GetDirectBufferAddress`) to stream sectors directly from `UsbRequest` into the Rust carving engine without copying byte arrays across the JVM heap.
- **Fail-Safe Guard:** Optionally halts immediately if an unrecognized file signature is encountered and exports a 64KB diagnostic header sample instead of risking bad parsing.
- **Two Recovery Modes:**
  - **Save to Phone (Recommended):** Keeps the SD card 100% Read-Only and exports photos/videos straight to your phone's Gallery or Downloads.
  - **Restore to SD Card:** Supports SHA-256 verified **Backup First → Write to Card** so your files stay protected on your phone if the USB cable disconnects mid-write.

---

## Supported Formats

- **Photos & Camera RAW:** `JPG/JPEG`, `HIF/HEIC`, `ARW` (Sony), `RAF` (Fujifilm), `CR3/CR2` (Canon), `NEF/NRW` (Nikon), `DNG/RWL` (Leica / Universal), `RW2` (Panasonic Lumix), `ORF` (Olympus / OM System)
- **Videos:** `MOV` (including Canon `qt/caqv`), `MP4/M4V/F4V/CRM`, `3GP/3G2`, `AVI`, `MKV/WEBM`, `MXF`, `MTS/M2TS/TS/MPG/MPEG`
- **Metadata Recovery:** Scans orphaned `DCIM/100xxx` directory clusters after exFAT Quick Format to recover original filenames and exact byte sizes when still present.

---

## Quick Installation (APK)

1. Download `SD-Card-Recovery-OTG-v0.2.0-EN.apk` from the [**Releases**](https://github.com/bastuaans-star/sd-card-recovery-otg/releases/latest) page.
2. Open the APK on Android 8.0 (API 26) or newer and allow installing from your browser/file manager.
3. Plug in your USB-C SD card reader, open the app, and tap **Grant USB OTG** → **Start SD Card OTG Scan**.

Full step-by-step guides:
- English: [USER_GUIDE_EN.txt](./USER_GUIDE_EN.txt)
- Tiếng Việt: [HUONG_DAN_CAI_DAT_VA_SU_DUNG.txt](./HUONG_DAN_CAI_DAT_VA_SU_DUNG.txt)

---

## Build from Source

Requires Rust toolchain (`cargo`, `rustup` Android targets), Android NDK, and Android SDK.

```bash
# 1. Run Rust unit & integration tests (format parsers + Fail-Safe Guard)
make test-rust

# 2. Generate a simulated Quick-Formatted SD card image and test the CLI
make test-cli

# 3. Compile Android native libraries (.so for arm64-v8a & x86_64) and Kotlin UniFFI bindings
make build-android-rust gen-bindings

# 4. Build the Android APK
make assemble-debug
```

---

## License

Released under the [MIT License](./LICENSE).
