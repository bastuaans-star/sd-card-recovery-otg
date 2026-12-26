use super::{
    CameraBrand, CarvedCandidate, EmbeddedPreview, FormatFingerprint, ImageFormat, ProbeOutcome,
};

/// Parses ISO Base Media File Format (`ftyp` container):
/// - Canon `.CR3` (`crx `)
/// - Camera/Mobile HEIF/HIF (`.HEIC`, `.HIF`: `heic`, `heix`, `mif1`, `msf1`, `hevc`)
/// - Flags unsupported ISOBMFF camera containers (e.g. Blackmagic/AVIF/MP4 before Phase 4 or unknown RAW box)
///   according to Fail-Safe Guard policy.
pub fn probe_isobmff(window: &[u8], lba: u64, sector_size: u32) -> ProbeOutcome {
    if window.len() < 16 || &window[4..8] != b"ftyp" {
        return ProbeOutcome::NotAHeader;
    }

    let ftyp_size = u32::from_be_bytes([window[0], window[1], window[2], window[3]]) as usize;
    if !(16..=4096).contains(&ftyp_size) {
        return ProbeOutcome::NotAHeader;
    }

    let compat_end = ftyp_size.min(window.len());
    let compat_brands = &window[16..compat_end];
    let has_compat = |tag: &[u8; 4]| compat_brands.chunks_exact(4).any(|b| b == tag);

    let major_brand = &window[8..12];
    let (format, brand) = match major_brand {
        b"crx " => (ImageFormat::CanonCr3, CameraBrand::Canon),
        b"heic" | b"heix" | b"mif1" | b"msf1" | b"hevc" => {
            if has_compat(b"crx ") {
                (ImageFormat::CanonCr3, CameraBrand::Canon)
            } else {
                (ImageFormat::Heif, CameraBrand::AppleOrMobile)
            }
        }
        // QuickTime .MOV (e.g., Canon `qt  ` + `caqv`, Nikon, Fuji, Lumix, Sony, Apple)
        b"qt  " => {
            let detected_brand = if has_compat(b"caqv") {
                CameraBrand::Canon
            } else {
                CameraBrand::Generic
            };
            (ImageFormat::MovVideo, detected_brand)
        }
        // Standard MP4 / M4V / Cinema RAW Light camera video containers
        b"mp41" | b"mp42" | b"isom" | b"iso2" | b"iso5" | b"iso6" | b"avc1" | b"M4V " | b"M4VH"
        | b"M4VP" | b"XAVC" | b"MP4 " | b"MSNV" | b"pana" | b"f4v " | b"dash" | b"NDXH"
        | b"NDXS" | b"crm " => {
            let detected_brand = if major_brand == b"crm " || has_compat(b"caqv") {
                CameraBrand::Canon
            } else if major_brand == b"XAVC"
                || major_brand == b"MSNV"
                || has_compat(b"XAVC")
            {
                CameraBrand::Sony
            } else if major_brand == b"pana" || has_compat(b"pana") {
                CameraBrand::PanasonicLumix
            } else {
                CameraBrand::Generic
            };
            (ImageFormat::Mp4Video, detected_brand)
        }
        // 3GPP / 3GPP2 mobile video containers
        b"3gp4" | b"3gp5" | b"3gp6" | b"3gp7" | b"3g2a" | b"3g2b" | b"3g2c" => {
            (ImageFormat::ThreeGpVideo, CameraBrand::Generic)
        }
        other => {
            let brand_ascii = String::from_utf8_lossy(other).to_string();
            // Only trigger if bytes 8..12 actually look like a printable 4CC brand (avoid random `ftyp` collision)
            if !other.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
                return ProbeOutcome::NotAHeader;
            }
            return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
                window,
                lba,
                sector_size,
                Some(brand_ascii.trim().to_ascii_uppercase()),
                None,
                format!("ISOBMFF (ftyp='{brand_ascii}')"),
                format!(
                    "Detected ISOBMFF container brand '{brand_ascii}' — not yet unlocked in this version."
                ),
            ));
        }
    };

    // Walk top-level boxes visible inside `window` to calculate exact file size when boxes fit or header boxes precede `mdat`
    let mut pos = 0usize;
    let mut total_size: Option<u64> = None;
    let mut saw_mdat = false;
    let mut embedded_preview: Option<EmbeddedPreview> = None;

    while pos + 8 <= window.len() {
        let sz32 = u32::from_be_bytes([
            window[pos],
            window[pos + 1],
            window[pos + 2],
            window[pos + 3],
        ]) as u64;
        let box_type = &window[pos + 4..pos + 8];
        if !box_type.iter().all(|&b| (0x20..=0x7E).contains(&b)) {
            break;
        }

        let box_len = if sz32 == 1 {
            if pos + 16 > window.len() {
                break;
            }
            u64::from_be_bytes(window[pos + 8..pos + 16].try_into().unwrap())
        } else if sz32 == 0 {
            break;
        } else {
            sz32
        };

        if box_len < 8 || box_len > (16 * 1024 * 1024 * 1024) {
            break;
        }

        // Canon CR3 stores a full JPEG preview inside top-level `uuid` (`EAF42B5E...` / `PRVW`) or `moov`
        if format == ImageFormat::CanonCr3 && embedded_preview.is_none() {
            let inspect_end = (pos + box_len as usize).min(window.len());
            if inspect_end > pos + 16 {
                if let Some(rel_jpg) = find_embedded_jpeg(&window[pos + 8..inspect_end]) {
                    embedded_preview = Some(EmbeddedPreview {
                        relative_offset: (pos + 8 + rel_jpg.0) as u64,
                        length: rel_jpg.1,
                    });
                }
            }
        }

        if box_type == b"mdat" {
            saw_mdat = true;
        }

        let next_pos = (pos as u64).saturating_add(box_len);
        total_size = Some(next_pos);

        if next_pos as usize > window.len() {
            // Even if `mdat` extends past our 64KB-256KB window, its 64-bit box header already told us where `mdat` ends!
            break;
        }
        pos = next_pos as usize;
    }

    let final_size = if saw_mdat { total_size } else { None };

    ProbeOutcome::Supported(CarvedCandidate {
        format,
        brand,
        camera_model: None,
        estimated_size_bytes: final_size,
        embedded_preview,
    })
}

/// Finds a self-contained embedded JPEG (`FF D8 FF` ... `FF D9`) inside a CR3 preview box.
fn find_embedded_jpeg(slice: &[u8]) -> Option<(usize, u32)> {
    let mut i = 0usize;
    while i + 4 < slice.len() {
        if slice[i] == 0xFF
            && slice[i + 1] == 0xD8
            && slice[i + 2] == 0xFF
            && matches!(slice[i + 3], 0xDB | 0xE0 | 0xE1)
        {
            // Look for matching EOI FF D9
            let mut j = i + 4;
            while j + 1 < slice.len() {
                if slice[j] == 0xFF && slice[j + 1] == 0xD9 {
                    let len = (j + 2) - i;
                    if len >= 128 {
                        return Some((i, len as u32));
                    }
                }
                j += 1;
            }
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_real_canon_qt_mov_header_from_fail_safe_report() {
        // Exact 32-byte header captured on OPPO CPH2659 from user's 16GB exFAT SD card (LBA 229824)
        let mut sample = vec![0u8; 512];
        let magic: [u8; 32] = [
            0x00, 0x00, 0x00, 0x18, 0x66, 0x74, 0x79, 0x70, 0x71, 0x74, 0x20, 0x20, 0x20, 0x12,
            0x08, 0x14, 0x71, 0x74, 0x20, 0x20, 0x63, 0x61, 0x71, 0x76, 0x03, 0xE3, 0xD4, 0xD4,
            0x6D, 0x64, 0x61, 0x74,
        ];
        sample[..32].copy_from_slice(&magic);

        match probe_isobmff(&sample, 229_824, 512) {
            ProbeOutcome::Supported(cand) => {
                assert_eq!(cand.format, ImageFormat::MovVideo);
                assert_eq!(cand.brand, CameraBrand::Canon);
                // ftyp (0x18 = 24) + mdat (0x03E3D4D4 = 65_262_804)
                assert_eq!(cand.estimated_size_bytes, Some(24 + 0x03E3_D4D4));
            }
            other => panic!("Expected Supported Canon MOV, got {:?}", other),
        }
    }
}
