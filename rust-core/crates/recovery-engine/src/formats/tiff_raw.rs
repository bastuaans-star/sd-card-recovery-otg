use super::jpeg::{classify_make_brand, extract_ascii};
use super::{
    CameraBrand, CarvedCandidate, EmbeddedPreview, FormatFingerprint, ImageFormat, ProbeOutcome,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TiffVariant {
    StandardLe,
    StandardBe,
    CanonCr2,
    PanasonicRw2,
    OlympusOrf,
}

/// Unified parser for TIFF and Custom-TIFF camera RAW formats:
/// - Sony `.ARW`
/// - Nikon `.NEF` / `.NRW`
/// - Canon `.CR2`
/// - Leica / Universal `.DNG` & `.RWL`
/// - Panasonic Lumix `.RW2`
/// - Olympus / OM System `.ORF`
/// If a proprietary TIFF RAW from an unsupported brand (e.g. Phase One `.IIQ`, Hasselblad `.3FR`, Leaf `.MOS`)
/// is encountered without `DNGVersion`, returns `ProbeOutcome::UnsupportedFormat` for Fail-Safe Immediate Stop.
pub fn probe_tiff_raw(window: &[u8], lba: u64, sector_size: u32) -> ProbeOutcome {
    if window.len() < 16 {
        return ProbeOutcome::NotAHeader;
    }

    // Check Phase One IIQ signature ("IIII" at bytes 8..12) early -> Fail-Safe Stop!
    if &window[0..4] == &[0x49, 0x49, 0x2A, 0x00] && &window[8..12] == b"IIII" {
        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
            window,
            lba,
            sector_size,
            Some("IIQ".to_string()),
            Some("Phase One".to_string()),
            "Phase One IIQ RAW",
            "Detected Phase One (.IIQ) signature without sensor strip size parser.",
        ));
    }

    let (variant, le) = match &window[0..4] {
        [0x49, 0x49, 0x2A, 0x00] => {
            if &window[8..10] == b"CR" && window[10] == 2 {
                (TiffVariant::CanonCr2, true)
            } else {
                (TiffVariant::StandardLe, true)
            }
        }
        [0x4D, 0x4D, 0x00, 0x2A] => (TiffVariant::StandardBe, false),
        [0x49, 0x49, 0x55, 0x00] => (TiffVariant::PanasonicRw2, true),
        [0x49, 0x49, 0x52, 0x4F] | [0x49, 0x49, 0x52, 0x53] => (TiffVariant::OlympusOrf, true),
        _ => return ProbeOutcome::NotAHeader,
    };

    let read_u16 = |off: usize| -> Option<u16> {
        let b = window.get(off..off + 2)?;
        Some(if le {
            u16::from_le_bytes([b[0], b[1]])
        } else {
            u16::from_be_bytes([b[0], b[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let b = window.get(off..off + 4)?;
        Some(if le {
            u32::from_le_bytes([b[0], b[1], b[2], b[3]])
        } else {
            u32::from_be_bytes([b[0], b[1], b[2], b[3]])
        })
    };

    let first_ifd = match read_u32(4) {
        Some(off) if (8..=65536).contains(&off) => off as usize,
        _ => return ProbeOutcome::NotAHeader,
    };
    if first_ifd + 2 > window.len() {
        return ProbeOutcome::NotAHeader;
    }
    let first_entry_count = match read_u16(first_ifd) {
        Some(c) if (1..=512).contains(&c) => c,
        _ => return ProbeOutcome::NotAHeader,
    };
    let _ = first_entry_count;

    // BFS queue over IFD chain + SubIFDs (`0x014A`) + ExifIFD (`0x8769`)
    let mut queue = vec![first_ifd];
    // Canon CR2 also has IFD3 offset stored at byte 12..16 in header if needed, though chained via next_ifd
    let mut visited = Vec::with_capacity(16);

    let mut make_str: Option<String> = None;
    let mut model_str: Option<String> = None;
    let mut has_dng_version = false;
    let mut max_extent: u64 = 0;
    let mut best_preview: Option<EmbeddedPreview> = None;

    while let Some(ifd_off) = queue.pop() {
        if ifd_off == 0 || visited.contains(&ifd_off) || visited.len() >= 24 {
            continue;
        }
        if ifd_off + 2 > window.len() {
            continue;
        }
        visited.push(ifd_off);

        let entry_count = match read_u16(ifd_off) {
            Some(c) if (1..=512).contains(&c) => c as usize,
            _ => continue,
        };
        let table_end = ifd_off + 2 + entry_count * 12;
        max_extent = max_extent.max((table_end + 4) as u64);

        let mut strip_offsets = Vec::new();
        let mut strip_counts = Vec::new();
        let mut tile_offsets = Vec::new();
        let mut tile_counts = Vec::new();
        let mut jpeg_if_off: Option<u32> = None;
        let mut jpeg_if_len: Option<u32> = None;

        for i in 0..entry_count {
            let e = ifd_off + 2 + i * 12;
            if e + 12 > window.len() {
                break;
            }
            let tag = match read_u16(e) {
                Some(t) => t,
                None => break,
            };
            let typ = read_u16(e + 2).unwrap_or(0);
            let cnt = read_u32(e + 4).unwrap_or(0) as usize;
            let val_u32 = read_u32(e + 8).unwrap_or(0);

            let elem_sz = tiff_type_size(typ);
            let total_val_bytes = cnt.saturating_mul(elem_sz);
            if total_val_bytes > 4 {
                max_extent = max_extent.max((val_u32 as u64).saturating_add(total_val_bytes as u64));
            }

            match tag {
                0x010F if typ == 2 => {
                    if make_str.is_none() {
                        make_str = extract_ascii(window, e + 8, cnt, val_u32 as usize);
                    }
                }
                0x0110 if typ == 2 => {
                    if model_str.is_none() {
                        model_str = extract_ascii(window, e + 8, cnt, val_u32 as usize);
                    }
                }
                0xC612 => {
                    has_dng_version = true;
                }
                // Panasonic RW2 / Leica RWL embedded full-size JPEG (`JpgFromRaw` tag 0x002E, type UNDEFINED/BYTE)
                0x002E if variant == TiffVariant::PanasonicRw2 && cnt > 128 => {
                    let off = val_u32 as u64;
                    let len = cnt as u32;
                    max_extent = max_extent.max(off + u64::from(len));
                    update_best_preview(&mut best_preview, off, len);
                }
                // SubIFDs (`0x014A`) or ExifIFD (`0x8769`)
                0x014A | 0x8769 => {
                    for ptr in read_u32_array(window, le, typ, cnt, e + 8, val_u32 as usize) {
                        if ptr > 0 {
                            queue.push(ptr as usize);
                        }
                    }
                }
                // Standard JPEGInterchangeFormat / Preview start & length
                0x0201 => jpeg_if_off = Some(val_u32),
                0x0202 => jpeg_if_len = Some(val_u32),
                // StripOffsets / StripByteCounts
                0x0111 => {
                    strip_offsets = read_u32_array(window, le, typ, cnt, e + 8, val_u32 as usize);
                }
                0x0117 => {
                    strip_counts = read_u32_array(window, le, typ, cnt, e + 8, val_u32 as usize);
                }
                // TileOffsets / TileByteCounts
                0x0144 => {
                    tile_offsets = read_u32_array(window, le, typ, cnt, e + 8, val_u32 as usize);
                }
                0x0145 => {
                    tile_counts = read_u32_array(window, le, typ, cnt, e + 8, val_u32 as usize);
                }
                _ => {}
            }
        }

        if let (Some(off), Some(len)) = (jpeg_if_off, jpeg_if_len) {
            if len > 128 {
                max_extent = max_extent.max(u64::from(off) + u64::from(len));
                update_best_preview(&mut best_preview, u64::from(off), len);
            }
        }

        for (&off, &len) in strip_offsets.iter().zip(strip_counts.iter()) {
            max_extent = max_extent.max(u64::from(off) + u64::from(len));
            // Some DNG/CR2/NEF store embedded JPEG preview in a single strip!
            if strip_offsets.len() == 1 && len > 256 && (off as usize) + 3 <= window.len() {
                let s = off as usize;
                if window[s] == 0xFF && window[s + 1] == 0xD8 && window[s + 2] == 0xFF {
                    update_best_preview(&mut best_preview, u64::from(off), len);
                }
            }
        }

        for (&off, &len) in tile_offsets.iter().zip(tile_counts.iter()) {
            max_extent = max_extent.max(u64::from(off) + u64::from(len));
        }

        if table_end + 4 <= window.len() {
            if let Some(next_ifd) = read_u32(table_end) {
                if next_ifd > 0 {
                    queue.push(next_ifd as usize);
                }
            }
        }
    }

    let make = make_str.as_deref().unwrap_or("");
    let brand = match variant {
        TiffVariant::CanonCr2 => CameraBrand::Canon,
        TiffVariant::PanasonicRw2 => {
            if make.to_ascii_uppercase().contains("LEICA") {
                CameraBrand::Leica
            } else {
                CameraBrand::PanasonicLumix
            }
        }
        TiffVariant::OlympusOrf => CameraBrand::OlympusOm,
        TiffVariant::StandardLe | TiffVariant::StandardBe => classify_make_brand(make),
    };

    let format = match variant {
        TiffVariant::CanonCr2 => ImageFormat::CanonCr2,
        TiffVariant::PanasonicRw2 => {
            if brand == CameraBrand::Leica {
                ImageFormat::LeicaOrUniversalDng
            } else {
                ImageFormat::PanasonicRw2
            }
        }
        TiffVariant::OlympusOrf => ImageFormat::OlympusOrf,
        TiffVariant::StandardLe | TiffVariant::StandardBe => {
            if has_dng_version {
                ImageFormat::LeicaOrUniversalDng
            } else {
                match brand {
                    CameraBrand::Sony => ImageFormat::SonyArw,
                    CameraBrand::Nikon => ImageFormat::NikonNef,
                    CameraBrand::Canon => ImageFormat::CanonCr2,
                    CameraBrand::Leica => ImageFormat::LeicaOrUniversalDng,
                    CameraBrand::PanasonicLumix => ImageFormat::PanasonicRw2,
                    CameraBrand::OlympusOm => ImageFormat::OlympusOrf,
                    _ => {
                        // Fail-Safe Guard! Unknown or unsupported proprietary TIFF RAW (e.g. Hasselblad 3FR, Pentax PEF without DNG, Leaf MOS)
                        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
                            window,
                            lba,
                            sector_size,
                            None,
                            make_str.clone(),
                            "TIFF-based Proprietary RAW",
                            format!(
                                "Detected proprietary TIFF/RAW format with unverified EOF layout (Make='{}') and no DNGVersion tag — halted by Fail-Safe.",
                                if make.is_empty() { "Unknown" } else { make }
                            ),
                        ));
                    }
                }
            }
        }
    };

    let estimated_size_bytes = if max_extent > 512 {
        Some(max_extent)
    } else {
        None
    };

    ProbeOutcome::Supported(CarvedCandidate {
        format,
        brand,
        camera_model: model_str,
        estimated_size_bytes,
        embedded_preview: best_preview,
    })
}

fn update_best_preview(current: &mut Option<EmbeddedPreview>, offset: u64, length: u32) {
    // Prefer the largest embedded JPEG preview under 8MB (high-res preview > tiny 160x120 Exif thumb)
    if length >= 128 && length <= 8 * 1024 * 1024 {
        match current {
            Some(prev) if prev.length >= length => {}
            _ => {
                *current = Some(EmbeddedPreview {
                    relative_offset: offset,
                    length,
                });
            }
        }
    }
}

fn tiff_type_size(typ: u16) -> usize {
    match typ {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 | 13 => 4,
        5 | 10 | 12 => 8,
        _ => 1,
    }
}

fn read_u32_array(
    buf: &[u8],
    le: bool,
    typ: u16,
    count: usize,
    inline_off: usize,
    ptr_off: usize,
) -> Vec<u32> {
    if count == 0 || count > 4096 {
        return Vec::new();
    }
    let elem_sz = match typ {
        3 => 2,
        4 | 13 => 4,
        _ => return Vec::new(),
    };
    let total = count * elem_sz;
    let base = if total <= 4 { inline_off } else { ptr_off };
    if base + total > buf.len() {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let o = base + i * elem_sz;
        let v = if elem_sz == 2 {
            if le {
                u32::from(u16::from_le_bytes([buf[o], buf[o + 1]]))
            } else {
                u32::from(u16::from_be_bytes([buf[o], buf[o + 1]]))
            }
        } else if le {
            u32::from_le_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]])
        } else {
            u32::from_be_bytes([buf[o], buf[o + 1], buf[o + 2], buf[o + 3]])
        };
        out.push(v);
    }
    out
}
