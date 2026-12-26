use super::{
    CameraBrand, CarvedCandidate, EmbeddedPreview, FormatFingerprint, ImageFormat, ProbeOutcome,
};

/// Fujifilm `.RAF` layout:
/// - 0..16:   `"FUJIFILMCCD-RAW "`
/// - 16..20:  Format version (e.g. `"0201"`)
/// - 28..60:  Camera model string (ASCII, null-padded)
/// - 84..88:  JPEG preview offset (Big-Endian u32)
/// - 88..92:  JPEG preview byte length (Big-Endian u32)
/// - 92..96:  CFA meta header offset (Big-Endian u32)
/// - 96..100: CFA meta header length (Big-Endian u32)
/// - 100..104: CFA raw sensor data offset (Big-Endian u32)
/// - 104..108: CFA raw sensor data byte length (Big-Endian u32)
pub fn probe_raf(window: &[u8], lba: u64, sector_size: u32) -> ProbeOutcome {
    if window.len() < 108 || !window.starts_with(b"FUJIFILMCCD-RAW ") {
        return ProbeOutcome::NotAHeader;
    }

    let model_raw = &window[28..60];
    let model_trimmed = model_raw.split(|&b| b == 0).next().unwrap_or(model_raw);
    let camera_model = String::from_utf8_lossy(model_trimmed).trim().to_string();
    let camera_model = if camera_model.is_empty() {
        None
    } else {
        Some(camera_model)
    };

    let jpeg_offset = u32::from_be_bytes(window[84..88].try_into().unwrap()) as u64;
    let jpeg_len = u32::from_be_bytes(window[88..92].try_into().unwrap());
    let meta_offset = u32::from_be_bytes(window[92..96].try_into().unwrap()) as u64;
    let meta_len = u32::from_be_bytes(window[96..100].try_into().unwrap()) as u64;
    let cfa_offset = u32::from_be_bytes(window[100..104].try_into().unwrap()) as u64;
    let cfa_len = u32::from_be_bytes(window[104..108].try_into().unwrap()) as u64;

    let total_size = [
        jpeg_offset.saturating_add(u64::from(jpeg_len)),
        meta_offset.saturating_add(meta_len),
        cfa_offset.saturating_add(cfa_len),
    ]
    .into_iter()
    .max()
    .unwrap_or(0);

    if total_size < 108 || total_size > 512 * 1024 * 1024 {
        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
            window,
            lba,
            sector_size,
            Some("RAF".to_string()),
            Some("Fujifilm".to_string()),
            "Fujifilm RAF (Unexpected Header Layout)",
            format!("RAF header reported unusual size ({total_size} bytes) — safely halted."),
        ));
    }

    let embedded_preview = if jpeg_offset >= 108 && jpeg_len > 128 {
        Some(EmbeddedPreview {
            relative_offset: jpeg_offset,
            length: jpeg_len,
        })
    } else {
        None
    };

    ProbeOutcome::Supported(CarvedCandidate {
        format: ImageFormat::FujifilmRaf,
        brand: CameraBrand::Fujifilm,
        camera_model,
        estimated_size_bytes: Some(total_size),
        embedded_preview,
    })
}
