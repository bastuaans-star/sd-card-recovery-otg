use crate::feed_session_zero_copy;
use jni::objects::{JByteBuffer, JClass};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;
use recovery_engine::format_hex_dump;

/// Zero-Copy hot data path: reads directly from Kotlin's `ByteBuffer.allocateDirect(...)`
/// filled by Android USB Mass Storage (`UsbRequest` / `bulkTransfer`) without copying bytes across JNI.
///
/// Return codes:
/// - `0`: Continue scanning normally
/// - `1`: HALT IMMEDIATELY (Fail-Safe Guard triggered on unsupported format; retrieve details via `FfiScanSession.lastStepResult()`)
/// - `< 0`: Error (invalid DirectByteBuffer, unknown session handle, alignment error)
#[no_mangle]
pub extern "system" fn Java_com_recovery_sdcard_bridge_NativeZeroCopyBridge_nativeFeedDirectBuffer(
    env: JNIEnv,
    _class: JClass,
    session_handle: jlong,
    start_lba: jlong,
    direct_buffer: JByteBuffer,
    valid_bytes: jint,
) -> jint {
    if session_handle <= 0 || start_lba < 0 || valid_bytes <= 0 {
        return -10;
    }
    let Ok(ptr) = env.get_direct_buffer_address(&direct_buffer) else {
        return -11;
    };
    let Ok(capacity) = env.get_direct_buffer_capacity(&direct_buffer) else {
        return -12;
    };
    let len = valid_bytes as usize;
    if len > capacity || ptr.is_null() {
        return -13;
    }

    // SAFETY: `ptr` points to a live JVM `DirectByteBuffer` pinned for the duration of this synchronous JNI call,
    // and `len <= capacity` was verified above.
    let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
    feed_session_zero_copy(session_handle as u64, start_lba as u64, slice)
}

/// Zero-Copy hex dump helper for Phase 1 OTG 1000-sector hardware PoC screen.
#[no_mangle]
pub extern "system" fn Java_com_recovery_sdcard_bridge_NativeZeroCopyBridge_nativeHexDumpDirectBuffer(
    env: JNIEnv,
    _class: JClass,
    direct_buffer: JByteBuffer,
    byte_offset_in_buf: jint,
    max_bytes: jint,
    display_base_addr: jlong,
) -> jstring {
    let fallback = || {
        env.new_string("Invalid DirectByteBuffer")
            .map(|s| s.into_raw())
            .unwrap_or(std::ptr::null_mut())
    };
    if byte_offset_in_buf < 0 || max_bytes <= 0 || display_base_addr < 0 {
        return fallback();
    }
    let Ok(ptr) = env.get_direct_buffer_address(&direct_buffer) else {
        return fallback();
    };
    let Ok(capacity) = env.get_direct_buffer_capacity(&direct_buffer) else {
        return fallback();
    };
    let off = byte_offset_in_buf as usize;
    if off >= capacity || ptr.is_null() {
        return fallback();
    }
    let avail = capacity - off;
    let take = avail.min(max_bytes as usize);
    // SAFETY: `off + take <= capacity` and `ptr` is valid during this JNI call.
    let slice = unsafe { std::slice::from_raw_parts(ptr.add(off), take) };
    let text = format_hex_dump(slice, display_base_addr as u64, take);
    env.new_string(text)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}
