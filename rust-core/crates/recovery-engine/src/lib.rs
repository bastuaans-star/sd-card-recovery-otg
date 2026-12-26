pub mod formats;
pub mod fs;
pub mod fs_writer;
pub mod io;
pub mod scanner;

pub use formats::{
    CameraBrand, CarvedCandidate, EmbeddedPreview, FormatFingerprint, ImageFormat, ProbeOutcome,
};
pub use fs::{
    inspect_boot_sectors, scan_orphan_directory_entries, scan_orphan_exfat_entries,
    BootInspectionReport, EntropyPreCheck, OrphanDirEntry,
};
pub use fs_writer::{
    ClusterCopyOp, DirectCardWritePlanner, DirectWritePlan, FileWritePlacement,
    MetadataReadRequest, OccupiedRange, RecoveryFileTarget, SectorPatch,
};
pub use io::{format_hex_dump, EngineError, ImageFileBlockSource, ReadOnlyBlockSource};
pub use scanner::{
    FailSafePolicy, DiscoveredFile, ScanConfig, ScanProgressSnapshot, ScanStopReason,
    StreamingRecoveryScanner, StepStatus,
};
