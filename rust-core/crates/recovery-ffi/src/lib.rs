mod jni_zero_copy;

use recovery_engine::{
    format_hex_dump, inspect_boot_sectors, DirectCardWritePlanner, DiscoveredFile, FailSafePolicy,
    OccupiedRange, RecoveryFileTarget, ScanConfig, StreamingRecoveryScanner, StepStatus,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

uniffi::setup_scaffolding!();

static NEXT_SESSION_HANDLE: AtomicU64 = AtomicU64::new(1);
static SESSION_REGISTRY: OnceLock<Mutex<HashMap<u64, Arc<FfiScanSession>>>> = OnceLock::new();

fn registry() -> &'static Mutex<HashMap<u64, Arc<FfiScanSession>>> {
    SESSION_REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiBootReport {
    pub sector_size: u32,
    pub inspected_bytes: u64,
    pub partition_scheme: String,
    pub filesystem_type: String,
    pub partition_start_lba: u64,
    pub volume_total_sectors: u64,
    pub cluster_heap_start_lba: Option<u64>,
    pub sectors_per_cluster: Option<u32>,
    pub bytes_per_cluster: Option<u32>,
    pub zero_byte_ratio: f32,
    pub ff_byte_ratio: f32,
    pub shannon_entropy: f32,
    pub likely_sd_erased: bool,
    pub advisory_message: String,
    pub hex_preview_sector0: String,
    pub hex_preview_vbr: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDiscoveredFile {
    pub id: u64,
    pub format_ext: String,
    pub format_display: String,
    pub camera_brand: String,
    pub camera_model: Option<String>,
    pub original_filename: Option<String>,
    pub start_lba: u64,
    pub size_bytes: Option<u64>,
    pub contiguous_confirmed: bool,
    pub thumbnail_path: Option<String>,
}

impl From<DiscoveredFile> for FfiDiscoveredFile {
    fn from(d: DiscoveredFile) -> Self {
        Self {
            id: d.id,
            format_ext: d.format.extension().to_string(),
            format_display: d.format.display_name().to_string(),
            camera_brand: d.brand.as_str().to_string(),
            camera_model: d.camera_model,
            original_filename: d.original_filename,
            start_lba: d.start_lba,
            size_bytes: d.size_bytes,
            contiguous_confirmed: d.contiguous_confirmed,
            thumbnail_path: d.thumbnail_path,
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiUnsupportedAlert {
    pub lba: u64,
    pub byte_offset: u64,
    pub magic_hex_32b: String,
    pub extension_hint: Option<String>,
    pub camera_make_hint: Option<String>,
    pub container_family: String,
    pub reason: String,
    pub saved_json_path: Option<String>,
    pub saved_bin_path: Option<String>,
}

#[derive(Debug, Clone, uniffi::Enum)]
pub enum FfiStepResult {
    Continue {
        new_files_count: u32,
    },
    HaltedUnsupportedFormat {
        alert: FfiUnsupportedAlert,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiProgressSnapshot {
    pub scanned_sectors: u64,
    pub total_sectors: u64,
    pub discovered_count: u64,
    pub halted: bool,
}

#[uniffi::export]
pub fn ffi_inspect_boot_window(bytes: Vec<u8>, sector_size: u32) -> FfiBootReport {
    let r = inspect_boot_sectors(&bytes, sector_size);
    FfiBootReport {
        sector_size: r.sector_size,
        inspected_bytes: r.inspected_bytes,
        partition_scheme: r.partition_scheme,
        filesystem_type: r.filesystem_type,
        partition_start_lba: r.partition_start_lba,
        volume_total_sectors: r.volume_total_sectors,
        cluster_heap_start_lba: r.cluster_heap_start_lba,
        sectors_per_cluster: r.sectors_per_cluster,
        bytes_per_cluster: r.bytes_per_cluster,
        zero_byte_ratio: r.entropy_check.zero_byte_ratio,
        ff_byte_ratio: r.entropy_check.ff_byte_ratio,
        shannon_entropy: r.entropy_check.shannon_entropy,
        likely_sd_erased: r.entropy_check.likely_sd_erased,
        advisory_message: r.entropy_check.advisory_message,
        hex_preview_sector0: r.hex_preview_sector0,
        hex_preview_vbr: r.hex_preview_vbr,
    }
}

#[uniffi::export]
pub fn ffi_format_hex_dump(bytes: Vec<u8>, base_offset: u64, max_bytes: u32) -> String {
    format_hex_dump(&bytes, base_offset, max_bytes as usize)
}

#[derive(uniffi::Object)]
pub struct FfiScanSession {
    handle_id: u64,
    inner: Mutex<StreamingRecoveryScanner>,
    last_step: Mutex<FfiStepResult>,
}

#[uniffi::export]
impl FfiScanSession {
    #[uniffi::constructor]
    pub fn new(
        sector_size: u32,
        total_sectors: u64,
        stop_immediately_on_unknown: bool,
        thumb_cache_dir: String,
        diagnostic_dir: String,
    ) -> Arc<Self> {
        let handle_id = NEXT_SESSION_HANDLE.fetch_add(1, Ordering::Relaxed);
        let cfg = ScanConfig {
            sector_size,
            total_sectors,
            fail_safe_policy: if stop_immediately_on_unknown {
                FailSafePolicy::StopImmediately
            } else {
                FailSafePolicy::RecordAndContinue
            },
            thumb_output_dir: if thumb_cache_dir.is_empty() {
                None
            } else {
                Some(PathBuf::from(thumb_cache_dir))
            },
            diagnostic_output_dir: if diagnostic_dir.is_empty() {
                None
            } else {
                Some(PathBuf::from(diagnostic_dir))
            },
        };
        let session = Arc::new(Self {
            handle_id,
            inner: Mutex::new(StreamingRecoveryScanner::new(cfg)),
            last_step: Mutex::new(FfiStepResult::Continue { new_files_count: 0 }),
        });
        if let Ok(mut reg) = registry().lock() {
            reg.insert(handle_id, Arc::clone(&session));
        }
        session
    }

    /// Native handle ID passed to `NativeZeroCopyBridge.nativeFeedDirectBuffer(handleId, ...)`
    /// so USB `DirectByteBuffer` blocks are scanned in-place with zero JVM-to-Rust copies.
    pub fn native_handle_id(&self) -> u64 {
        self.handle_id
    }

    pub fn progress(&self) -> FfiProgressSnapshot {
        let guard = self.inner.lock().unwrap();
        let p = guard.progress();
        FfiProgressSnapshot {
            scanned_sectors: p.scanned_sectors,
            total_sectors: p.total_sectors,
            discovered_count: p.discovered_count as u64,
            halted: p.halted,
        }
    }

    pub fn last_step_result(&self) -> FfiStepResult {
        self.last_step.lock().unwrap().clone()
    }

    pub fn list_discovered_files(&self) -> Vec<FfiDiscoveredFile> {
        let guard = self.inner.lock().unwrap();
        guard
            .discovered_files()
            .iter()
            .cloned()
            .map(FfiDiscoveredFile::from)
            .collect()
    }

    pub fn finish(&self) -> FfiStepResult {
        let res = {
            let mut guard = self.inner.lock().unwrap();
            map_step_status(guard.finish())
        };
        *self.last_step.lock().unwrap() = res.clone();
        res
    }

    pub fn release_handle(&self) {
        if let Ok(mut reg) = registry().lock() {
            reg.remove(&self.handle_id);
        }
    }
}

impl Drop for FfiScanSession {
    fn drop(&mut self) {
        if let Ok(mut reg) = registry().lock() {
            reg.remove(&self.handle_id);
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiMetadataReadRequest {
    pub start_lba: u64,
    pub sector_count: u32,
    pub purpose: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiRecoveryFileTarget {
    pub id: u64,
    pub filename: String,
    pub start_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiOccupiedRange {
    pub start_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiClusterCopyOp {
    pub src_lba: u64,
    pub dst_lba: u64,
    pub byte_len: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiSectorPatch {
    pub start_lba: u64,
    pub data: Vec<u8>,
    pub description: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiFileWritePlacement {
    pub id: u64,
    pub filename: String,
    pub dst_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiDirectWritePlan {
    pub filesystem_type: String,
    pub target_folder_name: String,
    pub restored_file_count: u32,
    pub copy_ops: Vec<FfiClusterCopyOp>,
    pub file_placements: Vec<FfiFileWritePlacement>,
    pub sector_patches: Vec<FfiSectorPatch>,
    pub verify_lba: u64,
    pub verify_expected_first_32b: Vec<u8>,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FfiWritePlanError {
    #[error("{detail}")]
    Failed { detail: String },
}

#[derive(uniffi::Object)]
pub struct FfiDirectWritePlanner {
    inner: Mutex<DirectCardWritePlanner>,
}

#[uniffi::export]
impl FfiDirectWritePlanner {
    #[uniffi::constructor]
    pub fn new(sector_size: u32) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(DirectCardWritePlanner::new(sector_size)),
        })
    }

    pub fn next_read_request(&self) -> Option<FfiMetadataReadRequest> {
        let guard = self.inner.lock().unwrap();
        guard.next_read_request().map(|r| FfiMetadataReadRequest {
            start_lba: r.start_lba,
            sector_count: r.sector_count,
            purpose: r.purpose,
        })
    }

    pub fn provide_read_data(&self, start_lba: u64, data: Vec<u8>) -> Result<(), FfiWritePlanError> {
        let mut guard = self.inner.lock().unwrap();
        guard
            .provide_read_data(start_lba, &data)
            .map_err(|e| FfiWritePlanError::Failed {
                detail: e.to_string(),
            })
    }

    pub fn build_plan(
        &self,
        selected_files: Vec<FfiRecoveryFileTarget>,
        all_discovered_ranges: Vec<FfiOccupiedRange>,
    ) -> Result<FfiDirectWritePlan, FfiWritePlanError> {
        let guard = self.inner.lock().unwrap();
        let targets: Vec<RecoveryFileTarget> = selected_files
            .into_iter()
            .map(|f| RecoveryFileTarget {
                id: f.id,
                filename: f.filename,
                start_lba: f.start_lba,
                size_bytes: f.size_bytes,
            })
            .collect();
        let ranges: Vec<OccupiedRange> = all_discovered_ranges
            .into_iter()
            .map(|r| OccupiedRange {
                start_lba: r.start_lba,
                size_bytes: r.size_bytes,
            })
            .collect();
        let plan = guard
            .build_plan(&targets, &ranges)
            .map_err(|e| FfiWritePlanError::Failed {
                detail: e.to_string(),
            })?;
        Ok(map_write_plan(plan))
    }

    pub fn build_clean_and_rewrite_plan(
        &self,
        backup_files: Vec<FfiRecoveryFileTarget>,
    ) -> Result<FfiDirectWritePlan, FfiWritePlanError> {
        let guard = self.inner.lock().unwrap();
        let targets: Vec<RecoveryFileTarget> = backup_files
            .into_iter()
            .map(|f| RecoveryFileTarget {
                id: f.id,
                filename: f.filename,
                start_lba: f.start_lba,
                size_bytes: f.size_bytes,
            })
            .collect();
        let plan = guard
            .build_clean_and_rewrite_plan(&targets)
            .map_err(|e| FfiWritePlanError::Failed {
                detail: e.to_string(),
            })?;
        Ok(map_write_plan(plan))
    }
}

fn map_write_plan(plan: recovery_engine::DirectWritePlan) -> FfiDirectWritePlan {
    FfiDirectWritePlan {
        filesystem_type: plan.filesystem_type,
        target_folder_name: plan.target_folder_name,
        restored_file_count: plan.restored_file_count,
        copy_ops: plan
            .copy_ops
            .into_iter()
            .map(|c| FfiClusterCopyOp {
                src_lba: c.src_lba,
                dst_lba: c.dst_lba,
                byte_len: c.byte_len,
            })
            .collect(),
        file_placements: plan
            .file_placements
            .into_iter()
            .map(|p| FfiFileWritePlacement {
                id: p.id,
                filename: p.filename,
                dst_lba: p.dst_lba,
                size_bytes: p.size_bytes,
            })
            .collect(),
        sector_patches: plan
            .sector_patches
            .into_iter()
            .map(|p| FfiSectorPatch {
                start_lba: p.start_lba,
                data: p.data,
                description: p.description,
            })
            .collect(),
        verify_lba: plan.verify_lba,
        verify_expected_first_32b: plan.verify_expected_first_32b,
    }
}

pub(crate) fn feed_session_zero_copy(handle_id: u64, start_lba: u64, slice: &[u8]) -> i32 {
    let session = {
        let Ok(reg) = registry().lock() else {
            return -1;
        };
        reg.get(&handle_id).cloned()
    };
    let Some(session) = session else {
        return -2;
    };

    let mapped = {
        let Ok(mut scanner) = session.inner.lock() else {
            return -3;
        };
        map_step_status(scanner.feed_sectors(start_lba, slice))
    };

    let code = match &mapped {
        FfiStepResult::Continue { .. } => 0,
        // 1 signals Kotlin USB loop to IMMEDIATELY stop reading & release UsbDeviceConnection!
        FfiStepResult::HaltedUnsupportedFormat { .. } => 1,
        FfiStepResult::Error { .. } => -4,
    };

    if let Ok(mut last) = session.last_step.lock() {
        *last = mapped;
    }
    code
}

fn map_step_status(
    res: Result<StepStatus, recovery_engine::EngineError>,
) -> FfiStepResult {
    match res {
        Ok(StepStatus::Continue { new_files }) => FfiStepResult::Continue {
            new_files_count: new_files.len() as u32,
        },
        Ok(StepStatus::HaltedUnsupported {
            fingerprint,
            saved_json_path,
            saved_bin_path,
        }) => FfiStepResult::HaltedUnsupportedFormat {
            alert: FfiUnsupportedAlert {
                lba: fingerprint.lba,
                byte_offset: fingerprint.byte_offset,
                magic_hex_32b: fingerprint.magic_hex_32b,
                extension_hint: fingerprint.extension_hint,
                camera_make_hint: fingerprint.camera_make_hint,
                container_family: fingerprint.container_family,
                reason: fingerprint.reason,
                saved_json_path,
                saved_bin_path,
            },
        },
        Err(e) => FfiStepResult::Error {
            message: e.to_string(),
        },
    }
}
