use super::{CameraBrand, CarvedCandidate, EmbeddedPreview, ImageFormat, ProbeOutcome};

/// Parses a JPEG file header, extracts any embedded Exif APP1 thumbnail without confusing its
/// inner `FF D9` for the outer file's EOF, and locates the true outer `FF D9` if within `window`.
pub fn probe_jpeg(window: &[u8]) -> ProbeOutcome {
    if window.len() < 4 || window[0] != 0xFF || window[1] != 0xD8 || window[2] != 0xFF {
        return ProbeOutcome::NotAHeader;
    }

    let mut pos = 2usize;
    let mut embedded_preview: Option<EmbeddedPreview> = None;
    let mut brand = CameraBrand::Generic;
    let mut model: Option<String> = None;
    let mut reached_sos = false;

    while pos + 4 <= window.len() {
        if window[pos] != 0xFF {
            // Invalid marker synchronization before SOS -> likely false positive magic bytes
            if pos < 16 {
                return ProbeOutcome::NotAHeader;
            }
            break;
        }
        // Skip fill bytes 0xFF
        while pos < window.len() && window[pos] == 0xFF {
            pos += 1;
        }
        if pos >= window.len() {
            break;
        }
        let marker = window[pos];
        pos += 1;

        // Standalone markers without length
        if marker == 0xD8 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
            continue;
        }
        if marker == 0xD9 {
            // EOI before SOS -> invalid/tiny
            return ProbeOutcome::Supported(CarvedCandidate {
                format: ImageFormat::Jpeg,
                brand,
                camera_model: model,
                estimated_size_bytes: Some(pos as u64),
                embedded_preview,
            });
        }

        if pos + 2 > window.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([window[pos], window[pos + 1]]) as usize;
        if seg_len < 2 {
            return ProbeOutcome::NotAHeader;
        }

        // APP1 Exif segment: extract Make/Model and embedded JPEG thumbnail offset!
        if marker == 0xE1 && pos + seg_len <= window.len() {
            let seg_payload = &window[pos + 2..pos + seg_len];
            if seg_payload.starts_with(b"Exif\0\0") && seg_payload.len() > 14 {
                let tiff_base_in_file = pos + 2 + 6;
                let tiff_slice = &seg_payload[6..];
                if let Some((b, m, thumb)) = inspect_exif_segment(tiff_slice, tiff_base_in_file) {
                    brand = b;
                    model = m;
                    embedded_preview = thumb;
                }
            }
        }

        if marker == 0xDA {
            // Start of Scan (SOS) of the MAIN JPEG image!
            reached_sos = true;
            pos += seg_len;
            break;
        }

        pos += seg_len;
    }

    // Scan entropy-coded main image stream for true outer EOI (FF D9), skipping stuffed FF 00 and RST markers
    let mut exact_eof: Option<u64> = None;
    if reached_sos {
        let mut i = pos;
        while i + 1 < window.len() {
            if window[i] == 0xFF {
                let next = window[i + 1];
                if next == 0x00 || (0xD0..=0xD7).contains(&next) || next == 0xFF {
                    if next == 0xFF {
                        i += 1;
                        continue;
                    }
                    i += 2;
                    continue;
                }
                if next == 0xD9 {
                    exact_eof = Some((i + 2) as u64);
                    break;
                }
            }
            i += 1;
        }
    }

    // Fallback preview: if no Exif thumbnail, the JPEG itself (when small enough) is its own preview
    if embedded_preview.is_none() {
        if let Some(eof) = exact_eof {
            if eof <= 512 * 1024 {
                embedded_preview = Some(EmbeddedPreview {
                    relative_offset: 0,
                    length: eof as u32,
                });
            }
        }
    }

    ProbeOutcome::Supported(CarvedCandidate {
        format: ImageFormat::Jpeg,
        brand,
        camera_model: model,
        estimated_size_bytes: exact_eof,
        embedded_preview,
    })
}

fn inspect_exif_segment(
    tiff: &[u8],
    tiff_base_in_file: usize,
) -> Option<(CameraBrand, Option<String>, Option<EmbeddedPreview>)> {
    let le = match tiff.get(0..4)? {
        [0x49, 0x49, 0x2A, 0x00] => true,
        [0x4D, 0x4D, 0x00, 0x2A] => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let b = tiff.get(off..off + 2)?;
        Some(if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let b = tiff.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };

    let ifd0_off = read_u32(4)? as usize;
    let mut make_str: Option<String> = None;
    let mut model_str: Option<String> = None;
    let mut thumb_off: Option<u32> = None;
    let mut thumb_len: Option<u32> = None;

    let mut cur_ifd = ifd0_off;
    for _depth in 0..2 {
        if cur_ifd == 0 || cur_ifd + 2 > tiff.len() {
            break;
        }
        let count = read_u16(cur_ifd)? as usize;
        if count > 256 {
            break;
        }
        for i in 0..count {
            let e = cur_ifd + 2 + i * 12;
            if e + 12 > tiff.len() {
                break;
            }
            let tag = read_u16(e)?;
            let typ = read_u16(e + 2)?;
            let cnt = read_u32(e + 4)? as usize;
            let val_u32 = read_u32(e + 8)?;

            match tag {
                0x010F if typ == 2 => {
                    make_str = extract_ascii(tiff, e + 8, cnt, val_u32 as usize);
                }
                0x0110 if typ == 2 => {
                    model_str = extract_ascii(tiff, e + 8, cnt, val_u32 as usize);
                }
                0x0201 => thumb_off = Some(val_u32),
                0x0202 => thumb_len = Some(val_u32),
                _ => {}
            }
        }
        let next_ptr_off = cur_ifd + 2 + count * 12;
        cur_ifd = read_u32(next_ptr_off).unwrap_or(0) as usize;
    }

    let brand = classify_make_brand(make_str.as_deref().unwrap_or(""));
    let preview = match (thumb_off, thumb_len) {
        (Some(off), Some(len)) if len > 64 && (off as usize) < tiff.len() => Some(EmbeddedPreview {
            relative_offset: (tiff_base_in_file + off as usize) as u64,
            length: len,
        }),
        _ => None,
    };

    Some((brand, model_str, preview))
}

pub(crate) fn extract_ascii(
    buf: &[u8],
    inline_off: usize,
    count: usize,
    ptr_off: usize,
) -> Option<String> {
    if count == 0 || count > 128 {
        return None;
    }
    let slice = if count <= 4 {
        buf.get(inline_off..inline_off + count)?
    } else {
        buf.get(ptr_off..ptr_off + count)?
    };
    let trimmed = slice.split(|&b| b == 0).next().unwrap_or(slice);
    let s = String::from_utf8_lossy(trimmed).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub(crate) fn classify_make_brand(make: &str) -> CameraBrand {
    let up = make.to_ascii_uppercase();
    if up.contains("SONY") {
        CameraBrand::Sony
    } else if up.contains("FUJIFILM") || up.contains("FUJI") {
        CameraBrand::Fujifilm
    } else if up.contains("CANON") {
        CameraBrand::Canon
    } else if up.contains("NIKON") {
        CameraBrand::Nikon
    } else if up.contains("LEICA") {
        CameraBrand::Leica
    } else if up.contains("PANASONIC") || up.contains("LUMIX") {
        CameraBrand::PanasonicLumix
    } else if up.contains("OLYMPUS") || up.contains("OM DIGITAL") || up.contains("OM SYSTEM") {
        CameraBrand::OlympusOm
    } else {
        CameraBrand::Generic
    }
}
