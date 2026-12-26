use crate::formats::{
    classify_dcim_extension, probe_sector_header, CameraBrand, EmbeddedPreview,
    ExtensionClassification, FormatFingerprint, ImageFormat, ProbeOutcome,
};
use crate::fs::{inspect_boot_sectors, scan_orphan_directory_entries, OrphanDirEntry};
use crate::io::EngineError;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FailSafePolicy {
    /// Immediately halt scanning, write 64KB header fingerprint, and signal USB layer to release card cleanly.
    StopImmediately,
    /// Log fingerprint and skip unknown item while continuing supported files.
    RecordAndContinue,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanConfig {
    pub sector_size: u32,
    pub total_sectors: u64,
    pub fail_safe_policy: FailSafePolicy,
    pub thumb_output_dir: Option<PathBuf>,
    pub diagnostic_output_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredFile {
    pub id: u64,
    pub format: ImageFormat,
    pub brand: CameraBrand,
    pub camera_model: Option<String>,
    pub original_filename: Option<String>,
    pub start_lba: u64,
    pub size_bytes: Option<u64>,
    pub contiguous_confirmed: bool,
    pub thumbnail_path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ScanStopReason {
    Completed,
    HaltedUnsupportedFormat {
        fingerprint: FormatFingerprint,
        saved_json_path: Option<String>,
        saved_bin_path: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StepStatus {
    Continue {
        new_files: Vec<DiscoveredFile>,
    },
    HaltedUnsupported {
        fingerprint: FormatFingerprint,
        saved_json_path: Option<String>,
        saved_bin_path: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanProgressSnapshot {
    pub scanned_sectors: u64,
    pub total_sectors: u64,
    pub discovered_count: usize,
    pub halted: bool,
}

struct PendingThumbExtraction {
    file_idx: usize,
    abs_start_byte: u64,
    length: usize,
    collected: Vec<u8>,
}

struct PendingJpegEof {
    file_idx: usize,
    file_start_byte: u64,
    prev_was_ff: bool,
}

/// Streaming sector-by-sector recovery scanner with bounded memory (<512 KB sliding window).
/// Designed to receive Zero-Copy `DirectByteBuffer` chunks directly from Android USB BOT.
pub struct StreamingRecoveryScanner {
    config: ScanConfig,
    window: Vec<u8>,
    window_start_lba: u64,
    next_probe_lba: u64,
    skip_carving_until_lba: u64,
    filesystem_type: String,
    cluster_heap_lba: Option<u64>,
    sectors_per_cluster: Option<u32>,
    boot_inspected: bool,
    orphan_by_lba: HashMap<u64, OrphanDirEntry>,
    pending_unsupported_lbas: HashMap<u64, OrphanDirEntry>,
    discovered: Vec<DiscoveredFile>,
    pending_thumbs: Vec<PendingThumbExtraction>,
    pending_jpeg_eof: Option<PendingJpegEof>,
    halted_reason: Option<ScanStopReason>,
    scanned_sectors: u64,
}

const MAX_WINDOW_BYTES: usize = 256 * 1024; // 256 KB rolling window
const PROBE_LOOKAHEAD_BYTES: usize = 64 * 1024; // 64 KB lookahead for TIFF IFDs + 64KB Fail-Safe dump

impl StreamingRecoveryScanner {
    pub fn new(config: ScanConfig) -> Self {
        Self {
            config,
            window: Vec::with_capacity(MAX_WINDOW_BYTES + 128 * 1024),
            window_start_lba: 0,
            next_probe_lba: 0,
            skip_carving_until_lba: 0,
            filesystem_type: "Unknown".to_string(),
            cluster_heap_lba: None,
            sectors_per_cluster: None,
            boot_inspected: false,
            orphan_by_lba: HashMap::new(),
            pending_unsupported_lbas: HashMap::new(),
            discovered: Vec::new(),
            pending_thumbs: Vec::new(),
            pending_jpeg_eof: None,
            halted_reason: None,
            scanned_sectors: 0,
        }
    }

    pub fn discovered_files(&self) -> &[DiscoveredFile] {
        &self.discovered
    }

    pub fn stop_reason(&self) -> Option<&ScanStopReason> {
        self.halted_reason.as_ref()
    }

    pub fn progress(&self) -> ScanProgressSnapshot {
        ScanProgressSnapshot {
            scanned_sectors: self.scanned_sectors,
            total_sectors: self.config.total_sectors,
            discovered_count: self.discovered.len(),
            halted: self.halted_reason.is_some(),
        }
    }

    /// Feeds the next contiguous chunk of raw sectors from USB OTG / `.img`.
    pub fn feed_sectors(&mut self, chunk_start_lba: u64, data: &[u8]) -> Result<StepStatus, EngineError> {
        if self.halted_reason.is_some() {
            return Err(EngineError::AlreadyHalted);
        }
        let sec_sz = self.config.sector_size as usize;
        if data.len() % sec_sz != 0 {
            return Err(EngineError::UnalignedBuffer(data.len(), self.config.sector_size));
        }
        if data.is_empty() {
            return Ok(StepStatus::Continue {
                new_files: Vec::new(),
            });
        }

        if self.window.is_empty() {
            self.window_start_lba = chunk_start_lba;
            self.next_probe_lba = chunk_start_lba;
        }

        let chunk_abs_byte_start = chunk_start_lba * u64::from(self.config.sector_size);
        self.collect_pending_thumbnails(chunk_abs_byte_start, data);
        self.scan_pending_jpeg_eof(chunk_abs_byte_start, data);

        self.window.extend_from_slice(data);
        self.scanned_sectors = chunk_start_lba + (data.len() / sec_sz) as u64;

        // Parse VBR geometry once we have at least 64KB from LBA 0
        if !self.boot_inspected && self.window_start_lba == 0 && self.window.len() >= 64 * 1024 {
            let report = inspect_boot_sectors(&self.window, self.config.sector_size);
            self.filesystem_type = report.filesystem_type;
            self.cluster_heap_lba = report.cluster_heap_start_lba;
            self.sectors_per_cluster = report.sectors_per_cluster;
            self.boot_inspected = true;
        }

        // Scan incoming chunk for surviving orphan exFAT/FAT32 subdirectory entries (e.g., DCIM/100MSDCF)
        let orphans = scan_orphan_directory_entries(
            data,
            chunk_start_lba,
            &self.filesystem_type,
            self.cluster_heap_lba,
            self.sectors_per_cluster,
        );
        for entry in orphans {
            match classify_dcim_extension(&entry.extension) {
                ExtensionClassification::SupportedImage(_) => {
                    if entry.first_lba > 0 {
                        self.orphan_by_lba.insert(entry.first_lba, entry);
                    }
                }
                ExtensionClassification::IgnorableSystemFile => {}
                ExtensionClassification::UnsupportedMediaFormat(ext) => {
                    if entry.first_lba >= self.next_probe_lba && entry.first_lba < self.config.total_sectors {
                        // Wait until we reach `entry.first_lba` if possible so we capture its actual 64KB file header!
                        self.pending_unsupported_lbas.insert(entry.first_lba, entry);
                    } else if self.config.fail_safe_policy == FailSafePolicy::StopImmediately {
                        let fp = FormatFingerprint::from_window(
                            data,
                            entry.source_dir_lba,
                            self.config.sector_size,
                            Some(ext.clone()),
                            None,
                            format!("Orphan DCIM Directory Entry (.{ext})"),
                            format!(
                                "Detected unsupported file '{}' (.{}) in card directory table — halted immediately to protect data.",
                                entry.filename, ext
                            ),
                        );
                        return Ok(self.trigger_halt(fp));
                    }
                }
            }
        }

        let is_at_end_of_disk = self.scanned_sectors >= self.config.total_sectors;
        self.process_window(is_at_end_of_disk)
    }

    /// Flushes any remaining tail sectors at EOF.
    pub fn finish(&mut self) -> Result<StepStatus, EngineError> {
        if let Some(ScanStopReason::HaltedUnsupportedFormat {
            fingerprint,
            saved_json_path,
            saved_bin_path,
        }) = &self.halted_reason
        {
            return Ok(StepStatus::HaltedUnsupported {
                fingerprint: fingerprint.clone(),
                saved_json_path: saved_json_path.clone(),
                saved_bin_path: saved_bin_path.clone(),
            });
        }
        let status = self.process_window(true)?;
        if self.halted_reason.is_none() {
            self.halted_reason = Some(ScanStopReason::Completed);
        }
        Ok(status)
    }

    fn process_window(&mut self, flush_all: bool) -> Result<StepStatus, EngineError> {
        let sec_sz = self.config.sector_size as usize;
        let mut newly_discovered = Vec::new();
        let min_lookahead = if flush_all { sec_sz } else { PROBE_LOOKAHEAD_BYTES };

        loop {
            let rel_sectors = (self.next_probe_lba.saturating_sub(self.window_start_lba)) as usize;
            let rel_off = rel_sectors * sec_sz;
            if rel_off >= self.window.len() || self.window.len() - rel_off < min_lookahead {
                break;
            }

            let cur_lba = self.next_probe_lba;
            let slice = &self.window[rel_off..];

            // 1. Check if an orphan directory entry flagged an unsupported file starting right at `cur_lba`!
            if let Some(unsup_entry) = self.pending_unsupported_lbas.remove(&cur_lba) {
                let fp = FormatFingerprint::from_window(
                    slice,
                    cur_lba,
                    self.config.sector_size,
                    Some(unsup_entry.extension.clone()),
                    None,
                    format!("Unsupported DCIM File ({})", unsup_entry.filename),
                    format!(
                        "Detected unsupported file '{}' (.{}) at LBA {} — captured 64KB header sample and halted safely.",
                        unsup_entry.filename, unsup_entry.extension, cur_lba
                    ),
                );
                if self.config.fail_safe_policy == FailSafePolicy::StopImmediately {
                    return Ok(self.trigger_halt(fp));
                } else {
                    self.save_fingerprint(&fp);
                }
            }

            // 2. Skip interior data sectors of an already-identified contiguous file (unless an orphan entry explicitly starts here)
            let has_orphan_here = self.orphan_by_lba.contains_key(&cur_lba);
            if cur_lba < self.skip_carving_until_lba && !has_orphan_here {
                self.next_probe_lba += 1;
                continue;
            }

            // 3. Do not carve VBR/MBR metadata at LBA 0
            if cur_lba > 0 || self.cluster_heap_lba == Some(0) {
                match probe_sector_header(slice, cur_lba, self.config.sector_size) {
                    ProbeOutcome::NotAHeader => {}
                    ProbeOutcome::UnsupportedFormat(fp) => {
                        if self.config.fail_safe_policy == FailSafePolicy::StopImmediately {
                            return Ok(self.trigger_halt(fp));
                        } else {
                            self.save_fingerprint(&fp);
                        }
                    }
                    ProbeOutcome::Supported(candidate) => {
                        let (orphan_size, orphan_contig, orphan_filename) =
                            match self.orphan_by_lba.get(&cur_lba) {
                                Some(o) => (
                                    Some(o.data_length),
                                    Some(o.contiguous_no_fat_chain),
                                    Some(o.filename.clone()),
                                ),
                                None => (None, None, None),
                            };
                        let final_size = orphan_size.or(candidate.estimated_size_bytes);
                        let contiguous = orphan_contig
                            .unwrap_or(candidate.estimated_size_bytes.is_some());

                        let file_id = (self.discovered.len() + 1) as u64;
                        let file_idx = self.discovered.len();
                        let file_start_byte = cur_lba * u64::from(self.config.sector_size);

                        let thumb_path = self.try_extract_or_queue_thumbnail(
                            file_id,
                            file_idx,
                            file_start_byte,
                            rel_off,
                            candidate.embedded_preview.as_ref(),
                        );

                        let item = DiscoveredFile {
                            id: file_id,
                            format: candidate.format,
                            brand: candidate.brand,
                            camera_model: candidate.camera_model,
                            original_filename: orphan_filename,
                            start_lba: cur_lba,
                            size_bytes: final_size,
                            contiguous_confirmed: contiguous,
                            thumbnail_path: thumb_path,
                        };

                        self.discovered.push(item.clone());
                        newly_discovered.push(item);

                        // Advance skip pointer across known contiguous body so embedded JPEG previews inside RAWs
                        // aren't double-counted as standalone `.JPG` files!
                        if let Some(sz) = final_size {
                            self.pending_jpeg_eof = None;
                            let body_sectors = (sz + u64::from(self.config.sector_size) - 1)
                                / u64::from(self.config.sector_size);
                            if body_sectors > 1 {
                                self.skip_carving_until_lba = cur_lba + body_sectors;
                            }
                        } else if candidate.format == ImageFormat::Jpeg {
                            // Multi-megabyte carved JPEG without directory entry: track streaming outer EOI (FF D9)
                            // starting past the already-inspected slice in `self.window`!
                            self.pending_jpeg_eof = Some(PendingJpegEof {
                                file_idx,
                                file_start_byte,
                                prev_was_ff: self.window.last().copied() == Some(0xFF),
                            });
                        }
                    }
                }
            }

            self.next_probe_lba += 1;
        }

        // Trim processed prefix of sliding window to keep RAM bounded (<256KB)
        let consumed_sectors = (self.next_probe_lba.saturating_sub(self.window_start_lba)) as usize;
        let consumed_bytes = consumed_sectors * sec_sz;
        if consumed_bytes >= MAX_WINDOW_BYTES && consumed_bytes <= self.window.len() {
            self.window.drain(..consumed_bytes);
            self.window_start_lba += consumed_sectors as u64;
        }

        Ok(StepStatus::Continue {
            new_files: newly_discovered,
        })
    }

    fn try_extract_or_queue_thumbnail(
        &mut self,
        file_id: u64,
        file_idx: usize,
        file_start_byte: u64,
        window_rel_off: usize,
        preview: Option<&EmbeddedPreview>,
    ) -> Option<String> {
        let out_dir = self.config.thumb_output_dir.as_ref()?;
        let p = preview?;
        let rel_off = p.relative_offset as usize;
        let len = p.length as usize;
        if len == 0 || len > 8 * 1024 * 1024 {
            return None;
        }
        let current_slice = &self.window[window_rel_off..];

        // Fast path: full embedded preview is already inside our rolling window!
        if rel_off + len <= current_slice.len() {
            let bytes = &current_slice[rel_off..rel_off + len];
            return write_thumbnail_file(out_dir, file_id, bytes);
        }

        // Streaming path: preview extends into upcoming sectors (common for 1–2MB preview inside 50MB ARW/RAF)
        let mut collected = Vec::with_capacity(len);
        if rel_off < current_slice.len() {
            collected.extend_from_slice(&current_slice[rel_off..]);
        }
        self.pending_thumbs.push(PendingThumbExtraction {
            file_idx,
            abs_start_byte: file_start_byte + p.relative_offset,
            length: len,
            collected,
        });
        None
    }

    fn collect_pending_thumbnails(&mut self, chunk_start_byte: u64, chunk: &[u8]) {
        let Some(out_dir) = self.config.thumb_output_dir.clone() else {
            self.pending_thumbs.clear();
            return;
        };
        let chunk_end_byte = chunk_start_byte + chunk.len() as u64;

        let mut remaining = Vec::new();
        for mut task in self.pending_thumbs.drain(..) {
            let next_needed_byte = task.abs_start_byte + task.collected.len() as u64;
            let end_needed_byte = task.abs_start_byte + task.length as u64;

            if next_needed_byte >= chunk_start_byte && next_needed_byte < chunk_end_byte {
                let start_in_chunk = (next_needed_byte - chunk_start_byte) as usize;
                let still_need = task.length - task.collected.len();
                let avail = (chunk.len() - start_in_chunk).min(still_need);
                task.collected
                    .extend_from_slice(&chunk[start_in_chunk..start_in_chunk + avail]);
            }

            if task.collected.len() >= task.length {
                let file_id = self.discovered[task.file_idx].id;
                if let Some(saved) = write_thumbnail_file(&out_dir, file_id, &task.collected) {
                    self.discovered[task.file_idx].thumbnail_path = Some(saved);
                }
            } else if end_needed_byte >= chunk_start_byte {
                remaining.push(task);
            }
        }
        self.pending_thumbs = remaining;
    }

    fn scan_pending_jpeg_eof(&mut self, chunk_start_byte: u64, chunk: &[u8]) {
        let Some(mut state) = self.pending_jpeg_eof.take() else {
            return;
        };
        if chunk_start_byte <= state.file_start_byte {
            self.pending_jpeg_eof = Some(state);
            return;
        }
        // Cap carved JPEG size at 64 MB to guard against corrupted streams missing FF D9
        if chunk_start_byte - state.file_start_byte > 64 * 1024 * 1024 {
            return;
        }
        for (i, &b) in chunk.iter().enumerate() {
            if state.prev_was_ff {
                if b == 0xD9 {
                    let eof_abs = chunk_start_byte + (i as u64) + 1;
                    let total_sz = eof_abs - state.file_start_byte;
                    self.discovered[state.file_idx].size_bytes = Some(total_sz);
                    let end_lba = (eof_abs + u64::from(self.config.sector_size) - 1)
                        / u64::from(self.config.sector_size);
                    self.skip_carving_until_lba = self.skip_carving_until_lba.max(end_lba);
                    return;
                }
                state.prev_was_ff = b == 0xFF;
            } else {
                state.prev_was_ff = b == 0xFF;
            }
        }
        self.pending_jpeg_eof = Some(state);
    }

    fn save_fingerprint(&self, fp: &FormatFingerprint) -> (Option<String>, Option<String>) {
        if let Some(dir) = &self.config.diagnostic_output_dir {
            if let Ok((j, b)) = fp.save_to_dir(dir) {
                return (
                    Some(j.to_string_lossy().to_string()),
                    Some(b.to_string_lossy().to_string()),
                );
            }
        }
        (None, None)
    }

    fn trigger_halt(&mut self, fp: FormatFingerprint) -> StepStatus {
        let (saved_json_path, saved_bin_path) = self.save_fingerprint(&fp);
        self.pending_thumbs.clear();
        self.halted_reason = Some(ScanStopReason::HaltedUnsupportedFormat {
            fingerprint: fp.clone(),
            saved_json_path: saved_json_path.clone(),
            saved_bin_path: saved_bin_path.clone(),
        });
        StepStatus::HaltedUnsupported {
            fingerprint: fp,
            saved_json_path,
            saved_bin_path,
        }
    }
}

fn write_thumbnail_file(dir: &PathBuf, file_id: u64, bytes: &[u8]) -> Option<String> {
    fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("thumb_{file_id:05}.jpg"));
    fs::write(&path, bytes).ok()?;
    Some(path.to_string_lossy().to_string())
}
