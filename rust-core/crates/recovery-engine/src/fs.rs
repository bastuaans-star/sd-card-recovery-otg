use crate::io::format_hex_dump;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntropyPreCheck {
    pub zero_byte_ratio: f32,
    pub ff_byte_ratio: f32,
    pub shannon_entropy: f32,
    pub likely_sd_erased: bool,
    pub advisory_message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootInspectionReport {
    pub sector_size: u32,
    pub inspected_bytes: u64,
    pub partition_scheme: String,
    pub filesystem_type: String,
    pub partition_start_lba: u64,
    pub volume_total_sectors: u64,
    pub cluster_heap_start_lba: Option<u64>,
    pub sectors_per_cluster: Option<u32>,
    pub bytes_per_cluster: Option<u32>,
    pub entropy_check: EntropyPreCheck,
    pub hex_preview_sector0: String,
    pub hex_preview_vbr: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OrphanDirEntry {
    pub filename: String,
    pub extension: String,
    pub first_cluster: u32,
    pub first_lba: u64,
    pub data_length: u64,
    pub contiguous_no_fat_chain: bool,
    pub is_deleted_marker: bool,
    pub source_dir_lba: u64,
}

/// Inspects the initial boot window (e.g. first 1000 sectors = 512 KB) read from USB OTG or `.img`.
pub fn inspect_boot_sectors(window: &[u8], sector_size: u32) -> BootInspectionReport {
    let sec_sz = (sector_size.max(512)) as usize;
    let entropy_check = compute_entropy_precheck(window, sec_sz);
    let hex_preview_sector0 = format_hex_dump(window, 0, sec_sz.min(512));

    if window.len() < 512 {
        return BootInspectionReport {
            sector_size,
            inspected_bytes: window.len() as u64,
            partition_scheme: "Truncated (<512B)".to_string(),
            filesystem_type: "Unknown".to_string(),
            partition_start_lba: 0,
            volume_total_sectors: 0,
            cluster_heap_start_lba: None,
            sectors_per_cluster: None,
            bytes_per_cluster: None,
            entropy_check,
            hex_preview_sector0,
            hex_preview_vbr: None,
        };
    }

    // Check if Sector 0 itself is directly an exFAT or FAT32 VBR (Superfloppy layout)
    if let Some(mut vbr) = parse_vbr(&window[..sec_sz.min(window.len())], 0, sector_size) {
        vbr.inspected_bytes = window.len() as u64;
        vbr.partition_scheme = "Direct VBR (Superfloppy)".to_string();
        vbr.entropy_check = entropy_check;
        vbr.hex_preview_sector0 = hex_preview_sector0;
        return vbr;
    }

    // Check MBR signature 0x55 0xAA at offset 510..512
    let has_boot_sig = window[510] == 0x55 && window[511] == 0xAA;
    if has_boot_sig {
        // Parse 4 primary partition entries at 446..510
        for idx in 0..4 {
            let off = 446 + idx * 16;
            let ptype = window[off + 4];
            let start_lba = u32::from_le_bytes([
                window[off + 8],
                window[off + 9],
                window[off + 10],
                window[off + 11],
            ]) as u64;
            let total_secs = u32::from_le_bytes([
                window[off + 12],
                window[off + 13],
                window[off + 14],
                window[off + 15],
            ]) as u64;

            if ptype == 0xEE {
                return BootInspectionReport {
                    sector_size,
                    inspected_bytes: window.len() as u64,
                    partition_scheme: "GPT (Protective MBR)".to_string(),
                    filesystem_type: "GPT Partitioned".to_string(),
                    partition_start_lba: start_lba,
                    volume_total_sectors: total_secs,
                    cluster_heap_start_lba: None,
                    sectors_per_cluster: None,
                    bytes_per_cluster: None,
                    entropy_check,
                    hex_preview_sector0,
                    hex_preview_vbr: None,
                };
            }

            if ptype != 0 && start_lba > 0 {
                let vbr_byte_off = (start_lba as usize).saturating_mul(sec_sz);
                if vbr_byte_off + 512 <= window.len() {
                    if let Some(mut vbr) = parse_vbr(
                        &window[vbr_byte_off..vbr_byte_off + sec_sz],
                        start_lba,
                        sector_size,
                    ) {
                        vbr.inspected_bytes = window.len() as u64;
                        vbr.partition_scheme = format!("MBR (Partition Type 0x{ptype:02X})");
                        vbr.entropy_check = entropy_check;
                        vbr.hex_preview_sector0 = hex_preview_sector0;
                        vbr.hex_preview_vbr = Some(format_hex_dump(
                            &window[vbr_byte_off..vbr_byte_off + 512],
                            vbr_byte_off as u64,
                            256,
                        ));
                        return vbr;
                    }
                }
                let fs_guess = match ptype {
                    0x07 => "exFAT / NTFS (VBR beyond initial window)",
                    0x0B | 0x0C => "FAT32 (VBR beyond initial window)",
                    _ => "Unknown MBR Partition",
                };
                return BootInspectionReport {
                    sector_size,
                    inspected_bytes: window.len() as u64,
                    partition_scheme: format!("MBR (Partition Type 0x{ptype:02X})"),
                    filesystem_type: fs_guess.to_string(),
                    partition_start_lba: start_lba,
                    volume_total_sectors: total_secs,
                    cluster_heap_start_lba: None,
                    sectors_per_cluster: None,
                    bytes_per_cluster: None,
                    entropy_check,
                    hex_preview_sector0,
                    hex_preview_vbr: None,
                };
            }
        }
    }

    BootInspectionReport {
        sector_size,
        inspected_bytes: window.len() as u64,
        partition_scheme: if has_boot_sig {
            "Bootable Sector (Unknown Table)".to_string()
        } else {
            "Raw / Unformatted".to_string()
        },
        filesystem_type: "Unknown".to_string(),
        partition_start_lba: 0,
        volume_total_sectors: 0,
        cluster_heap_start_lba: None,
        sectors_per_cluster: None,
        bytes_per_cluster: None,
        entropy_check,
        hex_preview_sector0,
        hex_preview_vbr: None,
    }
}

fn parse_vbr(vbr: &[u8], part_start_lba: u64, sector_size: u32) -> Option<BootInspectionReport> {
    if vbr.len() < 512 {
        return None;
    }
    // 1. Check exFAT OEM Name at offset 3..11 == "EXFAT   "
    if &vbr[3..11] == b"EXFAT   " {
        let vol_len = u64::from_le_bytes(vbr[72..80].try_into().ok()?);
        let cluster_heap_offset = u32::from_le_bytes(vbr[88..92].try_into().ok()?) as u64;
        let bytes_per_sec_shift = vbr[108];
        let secs_per_clus_shift = vbr[109];
        let spc = 1u32.checked_shl(u32::from(secs_per_clus_shift)).unwrap_or(64);
        let bps = 1u32.checked_shl(u32::from(bytes_per_sec_shift)).unwrap_or(sector_size);
        return Some(BootInspectionReport {
            sector_size: bps,
            inspected_bytes: 512,
            partition_scheme: String::new(),
            filesystem_type: "exFAT".to_string(),
            partition_start_lba: part_start_lba,
            volume_total_sectors: vol_len,
            cluster_heap_start_lba: Some(part_start_lba + cluster_heap_offset),
            sectors_per_cluster: Some(spc),
            bytes_per_cluster: Some(spc.saturating_mul(bps)),
            entropy_check: EntropyPreCheck {
                zero_byte_ratio: 0.0,
                ff_byte_ratio: 0.0,
                shannon_entropy: 0.0,
                likely_sd_erased: false,
                advisory_message: String::new(),
            },
            hex_preview_sector0: String::new(),
            hex_preview_vbr: None,
        });
    }

    // 2. Check FAT32 signature at offset 82..90 == "FAT32   "
    if &vbr[82..90] == b"FAT32   " {
        let bps = u16::from_le_bytes([vbr[11], vbr[12]]) as u32;
        let spc = u32::from(vbr[13]);
        let reserved_secs = u16::from_le_bytes([vbr[14], vbr[15]]) as u64;
        let num_fats = u64::from(vbr[16]);
        let total_secs_32 = u32::from_le_bytes([vbr[32], vbr[33], vbr[34], vbr[35]]) as u64;
        let fat_sz_32 = u32::from_le_bytes([vbr[36], vbr[37], vbr[38], vbr[39]]) as u64;
        let data_start_lba = part_start_lba + reserved_secs + num_fats * fat_sz_32;
        return Some(BootInspectionReport {
            sector_size: if bps >= 512 { bps } else { sector_size },
            inspected_bytes: 512,
            partition_scheme: String::new(),
            filesystem_type: "FAT32".to_string(),
            partition_start_lba: part_start_lba,
            volume_total_sectors: total_secs_32,
            cluster_heap_start_lba: Some(data_start_lba),
            sectors_per_cluster: Some(spc),
            bytes_per_cluster: Some(spc.saturating_mul(bps.max(512))),
            entropy_check: EntropyPreCheck {
                zero_byte_ratio: 0.0,
                ff_byte_ratio: 0.0,
                shannon_entropy: 0.0,
                likely_sd_erased: false,
                advisory_message: String::new(),
            },
            hex_preview_sector0: String::new(),
            hex_preview_vbr: None,
        });
    }

    None
}

fn compute_entropy_precheck(window: &[u8], sector_size: usize) -> EntropyPreCheck {
    // Skip sector 0..2 (MBR/VBR metadata) when window is large enough so we measure actual payload/table region
    let payload = if window.len() > sector_size * 4 {
        &window[sector_size * 2..]
    } else {
        window
    };
    if payload.is_empty() {
        return EntropyPreCheck {
            zero_byte_ratio: 1.0,
            ff_byte_ratio: 0.0,
            shannon_entropy: 0.0,
            likely_sd_erased: true,
            advisory_message: "Empty buffer.".to_string(),
        };
    }

    let mut counts = [0u64; 256];
    for &b in payload {
        counts[b as usize] += 1;
    }
    let total = payload.len() as f32;
    let zero_ratio = counts[0x00] as f32 / total;
    let ff_ratio = counts[0xFF] as f32 / total;

    let mut entropy = 0.0f32;
    for &c in &counts {
        if c > 0 {
            let p = c as f32 / total;
            entropy -= p * p.log2();
        }
    }

    // Note: in the first 1000 sectors (FAT/Bitmap area right after Quick Format), high zero ratio is normal!
    // True SD_ERASE warning is confirmed when Data Heap sectors ALSO have >99.5% 0x00 or 0xFF.
    let likely_erased = (zero_ratio > 0.998 || ff_ratio > 0.998) && window.len() >= 512 * 100;
    let advisory_message = if likely_erased {
        "Initial card region is almost all 0x00/0xFF (typical after Quick Format FAT wipe or hardware SD ERASE — check deeper in Cluster Heap).".to_string()
    } else {
        format!(
            "Non-zero data detected (Entropy {:.2} bits/byte) — good signal for file recovery.",
            entropy
        )
    };

    EntropyPreCheck {
        zero_byte_ratio: zero_ratio,
        ff_byte_ratio: ff_ratio,
        shannon_entropy: entropy,
        likely_sd_erased: likely_erased,
        advisory_message,
    }
}

/// Scans a sector/cluster buffer for surviving exFAT File + Stream Extension + File Name directory entries
/// (e.g. inside surviving `DCIM/100MSDCF`, `100CANON`, `100_FUJI` subdirectory clusters after Quick Format).
pub fn scan_orphan_exfat_entries(
    buf: &[u8],
    buf_start_lba: u64,
    cluster_heap_lba: Option<u64>,
    sectors_per_cluster: Option<u32>,
) -> Vec<OrphanDirEntry> {
    let mut results = Vec::new();
    if buf.len() < 96 {
        return results;
    }

    let mut idx = 0usize;
    while idx + 96 <= buf.len() {
        let entry_type = buf[idx];
        // Active File Entry (0x85) or Deleted File Entry (0x05)
        if entry_type == 0x85 || entry_type == 0x05 {
            let secondary_count = buf[idx + 1] as usize;
            let file_attrs = u16::from_le_bytes([buf[idx + 4], buf[idx + 5]]);
            let is_directory = (file_attrs & 0x0010) != 0;

            if (2..=18).contains(&secondary_count)
                && !is_directory
                && idx + (secondary_count + 1) * 32 <= buf.len()
            {
                let stream_off = idx + 32;
                let stream_type = buf[stream_off];
                // Stream Extension: 0xC0 (active) or 0x40 (deleted)
                if stream_type == 0xC0 || stream_type == 0x40 {
                    let flags = buf[stream_off + 1];
                    let no_fat_chain = (flags & 0x02) != 0;
                    let name_len = buf[stream_off + 3] as usize;
                    let first_cluster = u32::from_le_bytes([
                        buf[stream_off + 20],
                        buf[stream_off + 21],
                        buf[stream_off + 22],
                        buf[stream_off + 23],
                    ]);
                    let data_length = u64::from_le_bytes(
                        buf[stream_off + 24..stream_off + 32].try_into().unwrap_or([0; 8]),
                    );

                    // Decode UTF-16LE filename across 0xC1 / 0x41 entries
                    let mut utf16_chars = Vec::with_capacity(name_len);
                    let mut valid_name_entries = true;
                    for s in 1..secondary_count {
                        let fn_off = idx + (s + 1) * 32;
                        let fn_type = buf[fn_off];
                        if fn_type != 0xC1 && fn_type != 0x41 {
                            valid_name_entries = false;
                            break;
                        }
                        for c_idx in 0..15 {
                            if utf16_chars.len() >= name_len {
                                break;
                            }
                            let lo = buf[fn_off + 2 + c_idx * 2];
                            let hi = buf[fn_off + 2 + c_idx * 2 + 1];
                            let ch = u16::from_le_bytes([lo, hi]);
                            if ch == 0 {
                                break;
                            }
                            utf16_chars.push(ch);
                        }
                    }

                    if valid_name_entries
                        && !utf16_chars.is_empty()
                        && utf16_chars.len() == name_len
                        && first_cluster >= 2
                        && data_length > 0
                        && data_length < (1u64 << 40)
                    {
                        if let Ok(filename) = String::from_utf16(&utf16_chars) {
                            if is_plausible_filename(&filename) {
                                let ext = filename
                                    .rsplit_once('.')
                                    .map(|(_, e)| e.to_ascii_uppercase())
                                    .unwrap_or_default();
                                let first_lba = match (cluster_heap_lba, sectors_per_cluster) {
                                    (Some(heap), Some(spc)) => {
                                        heap + (u64::from(first_cluster - 2)) * u64::from(spc)
                                    }
                                    _ => 0,
                                };
                                let source_dir_lba = buf_start_lba + (idx / 512) as u64;
                                results.push(OrphanDirEntry {
                                    filename,
                                    extension: ext,
                                    first_cluster,
                                    first_lba,
                                    data_length,
                                    contiguous_no_fat_chain: no_fat_chain,
                                    is_deleted_marker: entry_type == 0x05,
                                    source_dir_lba,
                                });
                                idx += (secondary_count + 1) * 32;
                                continue;
                            }
                        }
                    }
                }
            }
        }
        idx += 32;
    }

    results
}

fn is_plausible_filename(s: &str) -> bool {
    if s.starts_with("._") || s.starts_with('.') {
        // Ignore macOS AppleDouble resource-fork sidecars (`._DSC0001.ARW`) & hidden dotfiles
        return false;
    }
    s.len() >= 3
        && s.len() <= 128
        && s.contains('.')
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' ' | '(' | ')')
        })
}

/// Scans both exFAT and FAT32 surviving subdirectory clusters (e.g. `DCIM/100MSDCF`, `100CANON`, `100_FUJI`).
pub fn scan_orphan_directory_entries(
    buf: &[u8],
    buf_start_lba: u64,
    filesystem_type: &str,
    cluster_heap_lba: Option<u64>,
    sectors_per_cluster: Option<u32>,
) -> Vec<OrphanDirEntry> {
    let mut entries = scan_orphan_exfat_entries(buf, buf_start_lba, cluster_heap_lba, sectors_per_cluster);
    if entries.is_empty() && (filesystem_type == "FAT32" || filesystem_type == "Unknown") {
        entries.extend(scan_orphan_fat32_entries(
            buf,
            buf_start_lba,
            cluster_heap_lba,
            sectors_per_cluster,
        ));
    }
    entries
}

/// Scans 32-byte FAT32 short (8.3) directory entries in surviving `DCIM/100xxx` clusters (common on <=32GB SDHC cards).
pub fn scan_orphan_fat32_entries(
    buf: &[u8],
    buf_start_lba: u64,
    cluster_heap_lba: Option<u64>,
    sectors_per_cluster: Option<u32>,
) -> Vec<OrphanDirEntry> {
    let mut out = Vec::new();
    for (i, rec) in buf.chunks_exact(32).enumerate() {
        let first = rec[0];
        if first == 0x00 || first == 0x2E {
            continue;
        }
        let attr = rec[11];
        // Skip LFN (0x0F), Volume ID (0x08), Directory (0x10), or invalid attribute bits
        if attr == 0x0F || (attr & 0x18) != 0 || (attr & 0xC0) != 0 {
            continue;
        }
        let is_deleted = first == 0xE5;
        let name_raw = &rec[0..8];
        let ext_raw = &rec[8..11];

        // Validate strict 8.3 printable uppercase ASCII characters
        let valid_ext = ext_raw
            .iter()
            .all(|&b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b' ');
        let valid_name = name_raw[if is_deleted { 1 } else { 0 }..]
            .iter()
            .all(|&b| {
                b.is_ascii_uppercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'_' | b'-' | b' ' | b'~')
            });
        if !valid_ext || !valid_name {
            continue;
        }

        let ext = String::from_utf8_lossy(ext_raw).trim().to_string();
        if ext.len() < 3 {
            continue;
        }
        let mut stem = String::from_utf8_lossy(name_raw).trim().to_string();
        if is_deleted {
            stem.replace_range(0..1, "_");
        }
        if stem.is_empty() {
            continue;
        }

        let hi_clus = u16::from_le_bytes([rec[20], rec[21]]) as u32;
        let lo_clus = u16::from_le_bytes([rec[26], rec[27]]) as u32;
        let first_cluster = (hi_clus << 16) | lo_clus;
        let data_length = u32::from_le_bytes([rec[28], rec[29], rec[30], rec[31]]) as u64;
        if first_cluster < 2 || data_length < 512 {
            continue;
        }

        let first_lba = match (cluster_heap_lba, sectors_per_cluster) {
            (Some(heap), Some(spc)) => heap + u64::from(first_cluster - 2) * u64::from(spc),
            _ => 0,
        };
        let filename = format!("{stem}.{ext}");
        out.push(OrphanDirEntry {
            filename,
            extension: ext,
            first_cluster,
            first_lba,
            data_length,
            contiguous_no_fat_chain: true,
            is_deleted_marker: is_deleted,
            source_dir_lba: buf_start_lba + ((i * 32) / 512) as u64,
        });
    }
    out
}
