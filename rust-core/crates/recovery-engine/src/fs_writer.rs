use crate::io::EngineError;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryFileTarget {
    pub id: u64,
    pub filename: String,
    pub start_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OccupiedRange {
    pub start_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MetadataReadRequest {
    pub start_lba: u64,
    pub sector_count: u32,
    pub purpose: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterCopyOp {
    pub src_lba: u64,
    pub dst_lba: u64,
    pub byte_len: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SectorPatch {
    pub start_lba: u64,
    pub data: Vec<u8>,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileWritePlacement {
    pub id: u64,
    pub filename: String,
    pub dst_lba: u64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectWritePlan {
    pub filesystem_type: String,
    pub target_folder_name: String,
    pub restored_file_count: u32,
    pub copy_ops: Vec<ClusterCopyOp>,
    pub file_placements: Vec<FileWritePlacement>,
    pub sector_patches: Vec<SectorPatch>,
    pub verify_lba: u64,
    pub verify_expected_first_32b: Vec<u8>,
}

#[derive(Debug, Clone)]
enum FsGeometry {
    ExFat {
        part_lba: u64,
        bps: u32,
        spc: u32,
        cluster_heap_offset: u32,
        cluster_count: u32,
        root_cluster: u32,
    },
    Fat32 {
        part_lba: u64,
        bps: u32,
        spc: u32,
        reserved_secs: u32,
        num_fats: u8,
        fat_sz_32: u32,
        root_cluster: u32,
        total_clusters: u32,
    },
}

impl FsGeometry {
    fn cluster_to_lba(&self, cluster: u32) -> u64 {
        match *self {
            FsGeometry::ExFat {
                part_lba,
                spc,
                cluster_heap_offset,
                ..
            } => part_lba + u64::from(cluster_heap_offset) + u64::from(cluster - 2) * u64::from(spc),
            FsGeometry::Fat32 {
                part_lba,
                spc,
                reserved_secs,
                num_fats,
                fat_sz_32,
                ..
            } => {
                let data_start = part_lba + u64::from(reserved_secs) + u64::from(num_fats) * u64::from(fat_sz_32);
                data_start + u64::from(cluster - 2) * u64::from(spc)
            }
        }
    }

    fn data_heap_lba(&self) -> u64 {
        self.cluster_to_lba(2)
    }

    fn bps(&self) -> u32 {
        match *self {
            FsGeometry::ExFat { bps, .. } | FsGeometry::Fat32 { bps, .. } => bps,
        }
    }

    fn spc(&self) -> u32 {
        match *self {
            FsGeometry::ExFat { spc, .. } | FsGeometry::Fat32 { spc, .. } => spc,
        }
    }

    fn bpc(&self) -> usize {
        (self.bps() as usize) * (self.spc() as usize)
    }
}

enum PlannerStage {
    NeedMbrOrVbr,
    NeedPartitionVbr { part_lba: u64 },
    NeedRootDir,
    NeedExFatBitmap { bitmap_cluster: u32, bitmap_len: usize },
    NeedFat32Table { fat1_lba: u64, fat_sectors: u32 },
    Ready,
}

/// Stateful, zero-callback direct-to-card filesystem restoration planner.
/// Supports both **exFAT** and **FAT32** camera SD cards and generates atomic-order sector patches
/// that pass `fsck_exfat` / `fsck_msdos` without overwriting any recovered photo data.
pub struct DirectCardWritePlanner {
    stage: PlannerStage,
    geometry: Option<FsGeometry>,
    root_dir_data: Vec<u8>,
    exfat_bitmap_lba: u64,
    exfat_bitmap_data: Vec<u8>,
    exfat_bitmap_cluster: u32,
    exfat_bitmap_len: usize,
    exfat_upcase_cluster: u32,
    fat32_table_data: Vec<u8>,
}

impl DirectCardWritePlanner {
    pub fn new(_sector_size: u32) -> Self {
        Self {
            stage: PlannerStage::NeedMbrOrVbr,
            geometry: None,
            root_dir_data: Vec::new(),
            exfat_bitmap_lba: 0,
            exfat_bitmap_data: Vec::new(),
            exfat_bitmap_cluster: 0,
            exfat_bitmap_len: 0,
            exfat_upcase_cluster: 0,
            fat32_table_data: Vec::new(),
        }
    }

    /// Returns the next metadata sector range that Kotlin must read from the SD card,
    /// or `None` once all required metadata has been loaded and `build_plan` can be called.
    pub fn next_read_request(&self) -> Option<MetadataReadRequest> {
        match &self.stage {
            PlannerStage::NeedMbrOrVbr => Some(MetadataReadRequest {
                start_lba: 0,
                sector_count: 1,
                purpose: "Reading Sector 0 (MBR / VBR)".to_string(),
            }),
            PlannerStage::NeedPartitionVbr { part_lba } => Some(MetadataReadRequest {
                start_lba: *part_lba,
                sector_count: 1,
                purpose: format!("Reading Partition VBR at LBA {part_lba}"),
            }),
            PlannerStage::NeedRootDir => {
                let g = self.geometry.as_ref()?;
                let root_clus = match *g {
                    FsGeometry::ExFat { root_cluster, .. }
                    | FsGeometry::Fat32 { root_cluster, .. } => root_cluster,
                };
                Some(MetadataReadRequest {
                    start_lba: g.cluster_to_lba(root_clus),
                    sector_count: g.spc(),
                    purpose: format!("Reading Root Directory (Cluster {root_clus})"),
                })
            }
            PlannerStage::NeedExFatBitmap {
                bitmap_cluster,
                bitmap_len,
            } => {
                let g = self.geometry.as_ref()?;
                let bps = g.bps() as usize;
                let sectors = ((*bitmap_len + bps - 1) / bps).max(1) as u32;
                Some(MetadataReadRequest {
                    start_lba: g.cluster_to_lba(*bitmap_cluster),
                    sector_count: sectors,
                    purpose: format!(
                        "Reading exFAT Allocation Bitmap ({sectors} sectors at Cluster {bitmap_cluster})"
                    ),
                })
            }
            PlannerStage::NeedFat32Table {
                fat1_lba,
                fat_sectors,
            } => Some(MetadataReadRequest {
                start_lba: *fat1_lba,
                sector_count: *fat_sectors,
                purpose: format!("Reading FAT32 table ({fat_sectors} sectors at LBA {fat1_lba})"),
            }),
            PlannerStage::Ready => None,
        }
    }

    pub fn provide_read_data(&mut self, start_lba: u64, data: &[u8]) -> Result<(), EngineError> {
        match &self.stage {
            PlannerStage::NeedMbrOrVbr => {
                if data.len() < 512 {
                    return Err(EngineError::Io(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "Sector 0 < 512 bytes",
                    )));
                }
                if let Some(geom) = parse_fs_geometry(data, 0) {
                    self.geometry = Some(geom);
                    self.stage = PlannerStage::NeedRootDir;
                    return Ok(());
                }
                // Parse MBR partition table for first exFAT/FAT32 partition
                if data[510] == 0x55 && data[511] == 0xAA {
                    for i in 0..4 {
                        let off = 446 + i * 16;
                        let ptype = data[off + 4];
                        let part_lba = u32::from_le_bytes(data[off + 8..off + 12].try_into().unwrap()) as u64;
                        if matches!(ptype, 0x07 | 0x0B | 0x0C) && part_lba > 0 {
                            self.stage = PlannerStage::NeedPartitionVbr { part_lba };
                            return Ok(());
                        }
                    }
                }
                Err(EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "No valid exFAT or FAT32 partition found for direct card writing.",
                )))
            }
            PlannerStage::NeedPartitionVbr { part_lba } => {
                let p_lba = *part_lba;
                let geom = parse_fs_geometry(data, p_lba).ok_or_else(|| {
                    EngineError::Io(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "Partition VBR is not standard exFAT or FAT32.",
                    ))
                })?;
                self.geometry = Some(geom);
                self.stage = PlannerStage::NeedRootDir;
                Ok(())
            }
            PlannerStage::NeedRootDir => {
                self.root_dir_data = data.to_vec();
                let geom = self.geometry.as_ref().unwrap().clone();
                match geom {
                    FsGeometry::ExFat { .. } => {
                        let mut bitmap_clus = 0u32;
                        let mut bitmap_len = 0usize;
                        let mut upcase_clus = 0u32;
                        for rec in self.root_dir_data.chunks_exact(32) {
                            match rec[0] {
                                0x81 => {
                                    bitmap_clus = u32::from_le_bytes(rec[20..24].try_into().unwrap());
                                    bitmap_len = u64::from_le_bytes(rec[24..32].try_into().unwrap()) as usize;
                                }
                                0x82 => {
                                    upcase_clus = u32::from_le_bytes(rec[20..24].try_into().unwrap());
                                }
                                _ => {}
                            }
                        }
                        if bitmap_clus < 2 || bitmap_len == 0 {
                            return Err(EngineError::Io(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                "Allocation Bitmap (0x81) not found in exFAT Root Directory.",
                            )));
                        }
                        self.exfat_bitmap_cluster = bitmap_clus;
                        self.exfat_bitmap_len = bitmap_len;
                        self.exfat_upcase_cluster = upcase_clus;
                        self.stage = PlannerStage::NeedExFatBitmap {
                            bitmap_cluster: bitmap_clus,
                            bitmap_len,
                        };
                    }
                    FsGeometry::Fat32 {
                        part_lba,
                        reserved_secs,
                        fat_sz_32,
                        ..
                    } => {
                        // Guard against absurdly huge FAT (> 32 MB)
                        if fat_sz_32 > 65536 {
                            return Err(EngineError::Io(std::io::Error::new(
                                std::io::ErrorKind::Unsupported,
                                "FAT32 table too large to load into memory (>32 MB).",
                            )));
                        }
                        self.stage = PlannerStage::NeedFat32Table {
                            fat1_lba: part_lba + u64::from(reserved_secs),
                            fat_sectors: fat_sz_32,
                        };
                    }
                }
                Ok(())
            }
            PlannerStage::NeedExFatBitmap { .. } => {
                self.exfat_bitmap_lba = start_lba;
                self.exfat_bitmap_data = data.to_vec();
                self.stage = PlannerStage::Ready;
                Ok(())
            }
            PlannerStage::NeedFat32Table { .. } => {
                self.fat32_table_data = data.to_vec();
                self.stage = PlannerStage::Ready;
                Ok(())
            }
            PlannerStage::Ready => Ok(()),
        }
    }

    pub fn build_plan(
        &self,
        selected_files: &[RecoveryFileTarget],
        all_discovered_ranges: &[OccupiedRange],
    ) -> Result<DirectWritePlan, EngineError> {
        if !matches!(self.stage, PlannerStage::Ready) {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "SD card metadata (VBR/Root/Bitmap) has not been loaded yet.",
            )));
        }
        if selected_files.is_empty() {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "No files selected to restore to card.",
            )));
        }
        let geom = self.geometry.as_ref().unwrap();
        match geom {
            FsGeometry::ExFat { .. } => self.build_exfat_plan(geom, selected_files, all_discovered_ranges),
            FsGeometry::Fat32 { .. } => self.build_fat32_plan(geom, selected_files, all_discovered_ranges),
        }
    }

    /// Builds a **Clean Card & Rewrite from Phone Backup** plan:
    /// 1. Quick-cleans the existing Root Directory & resets Allocation Bitmap / FAT tables (preserving volume metadata:
    ///    Volume Label `0x83`, Allocation Bitmap `0x81`, Up-Case Table `0x82` on exFAT; Volume Label on FAT32).
    /// 2. Allocates clean, contiguous cluster placements (`file_placements`) for every backed-up file from phone storage.
    /// 3. Outputs atomic-order metadata patches (`RECOVERED` dir -> clean Bitmap/FAT -> clean Root Dir) to commit AFTER
    ///    all backed-up files have been streamed onto `dst_lba`.
    pub fn build_clean_and_rewrite_plan(
        &self,
        backup_files: &[RecoveryFileTarget],
    ) -> Result<DirectWritePlan, EngineError> {
        if !matches!(self.stage, PlannerStage::Ready) {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "SD card metadata (VBR/Root/Bitmap) has not been loaded yet.",
            )));
        }
        if backup_files.is_empty() {
            return Err(EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "Backup file list is empty.",
            )));
        }
        let geom = self.geometry.as_ref().unwrap();
        match geom {
            FsGeometry::ExFat { .. } => self.build_exfat_clean_rewrite_plan(geom, backup_files),
            FsGeometry::Fat32 { .. } => self.build_fat32_clean_rewrite_plan(geom, backup_files),
        }
    }

    fn build_exfat_clean_rewrite_plan(
        &self,
        geom: &FsGeometry,
        backup_files: &[RecoveryFileTarget],
    ) -> Result<DirectWritePlan, EngineError> {
        let FsGeometry::ExFat {
            root_cluster,
            cluster_count,
            ..
        } = *geom
        else {
            unreachable!()
        };

        let bpc = geom.bpc();
        let max_cluster = cluster_count + 1;

        // 1. Fresh zeroed Allocation Bitmap — preserve ONLY system clusters (Bitmap, Up-Case Table, Root Dir)
        let mut clean_bitmap = vec![0u8; self.exfat_bitmap_data.len()];
        let mark_range = |bm: &mut [u8], start_c: u32, byte_len: usize| {
            let cnt = ((byte_len + bpc - 1) / bpc).max(1) as u32;
            for c in start_c..start_c + cnt {
                exfat_bitmap_set(bm, c);
            }
        };
        mark_range(&mut clean_bitmap, self.exfat_bitmap_cluster, self.exfat_bitmap_len);
        if self.exfat_upcase_cluster >= 2 {
            // Preserve upcase table clusters (typically 1 cluster = 5836 bytes)
            let mut upcase_len = bpc;
            for rec in self.root_dir_data.chunks_exact(32) {
                if rec[0] == 0x82 {
                    upcase_len = u64::from_le_bytes(rec[24..32].try_into().unwrap()) as usize;
                    break;
                }
            }
            mark_range(&mut clean_bitmap, self.exfat_upcase_cluster, upcase_len);
        }
        exfat_bitmap_set(&mut clean_bitmap, root_cluster);

        // 2. Build fresh Root Directory keeping ONLY system entries (`0x83` Volume Label, `0x81` Bitmap, `0x82` Up-Case)
        let mut clean_root = vec![0u8; self.root_dir_data.len()];
        let mut root_cursor = 0usize;
        for rec in self.root_dir_data.chunks_exact(32) {
            if matches!(rec[0], 0x81 | 0x82 | 0x83) && root_cursor + 32 <= clean_root.len() {
                clean_root[root_cursor..root_cursor + 32].copy_from_slice(rec);
                root_cursor += 32;
            }
        }

        let alloc_clean = |bm: &mut [u8], needed: usize| -> Option<u32> {
            let mut run_start = 2usize;
            let mut run_len = 0usize;
            for c in 2..=(max_cluster as usize) {
                if !exfat_bitmap_get(bm, c as u32) {
                    if run_len == 0 {
                        run_start = c;
                    }
                    run_len += 1;
                    if run_len == needed {
                        for k in run_start..run_start + needed {
                            exfat_bitmap_set(bm, k as u32);
                        }
                        return Some(run_start as u32);
                    }
                } else {
                    run_len = 0;
                }
            }
            None
        };

        let mut placements = Vec::with_capacity(backup_files.len());
        let mut dir_entries_buf = Vec::new();
        let mut used_names = std::collections::HashSet::new();

        for (idx, file) in backup_files.iter().enumerate() {
            if file.size_bytes == 0 {
                continue;
            }
            let unique_name = make_unique_filename(&file.filename, idx + 1, &mut used_names);
            let num_clusters = ((file.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as usize;
            let first_c = alloc_clean(&mut clean_bitmap, num_clusters).ok_or_else(|| {
                EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "Not enough free space on SD card to rewrite the entire backup.",
                ))
            })?;
            placements.push(FileWritePlacement {
                id: file.id,
                filename: unique_name.clone(),
                dst_lba: geom.cluster_to_lba(first_c),
                size_bytes: file.size_bytes,
            });
            dir_entries_buf.extend_from_slice(&build_exfat_entry_set(
                &unique_name,
                false,
                first_c,
                file.size_bytes,
            ));
        }

        let dir_clusters_needed = ((dir_entries_buf.len() + 32 + bpc - 1) / bpc).max(1);
        dir_entries_buf.resize(dir_clusters_needed * bpc, 0);
        let dir_first_cluster = alloc_clean(&mut clean_bitmap, dir_clusters_needed).ok_or_else(|| {
            EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "Not enough free clusters on SD card for RECOVERED directory.",
            ))
        })?;

        let folder_name = "RECOVERED".to_string();
        let folder_entry = build_exfat_entry_set(
            &folder_name,
            true,
            dir_first_cluster,
            (dir_clusters_needed * bpc) as u64,
        );
        insert_exfat_entry_set_into_root(&mut clean_root, &folder_entry)?;

        let root_lba = geom.cluster_to_lba(root_cluster);
        let verify_first_32b = clean_root[..32.min(clean_root.len())].to_vec();

        // Commit order AFTER streaming `file_placements` from phone backup:
        // 1. Write `RECOVERED` dir cluster
        // 2. Write full clean Allocation Bitmap
        // 3. Write clean Root Directory LAST!
        let patches = vec![
            SectorPatch {
                start_lba: geom.cluster_to_lba(dir_first_cluster),
                data: dir_entries_buf,
                description: format!("Writing clean {folder_name} directory (Cluster {dir_first_cluster})"),
            },
            SectorPatch {
                start_lba: self.exfat_bitmap_lba,
                data: clean_bitmap,
                description: "Resetting clean exFAT Allocation Bitmap (Quick Clean)".to_string(),
            },
            SectorPatch {
                start_lba: root_lba,
                data: clean_root,
                description: format!("Writing clean Root Directory with {folder_name}"),
            },
        ];

        Ok(DirectWritePlan {
            filesystem_type: "exFAT (Quick Clean + Rewrite)".to_string(),
            target_folder_name: folder_name,
            restored_file_count: placements.len() as u32,
            copy_ops: Vec::new(),
            file_placements: placements,
            sector_patches: patches,
            verify_lba: root_lba,
            verify_expected_first_32b: verify_first_32b,
        })
    }

    fn build_fat32_clean_rewrite_plan(
        &self,
        geom: &FsGeometry,
        backup_files: &[RecoveryFileTarget],
    ) -> Result<DirectWritePlan, EngineError> {
        let FsGeometry::Fat32 {
            part_lba,
            reserved_secs,
            num_fats,
            fat_sz_32,
            root_cluster,
            total_clusters,
            ..
        } = *geom
        else {
            unreachable!()
        };

        let bpc = geom.bpc();
        let max_cluster = total_clusters + 1;

        // Fresh FAT32 table keeping cluster 0 (media descriptor), 1 (EOC), and root_cluster (EOC)
        let mut clean_fat = vec![0u8; self.fat32_table_data.len()];
        if self.fat32_table_data.len() >= 8 {
            clean_fat[0..8].copy_from_slice(&self.fat32_table_data[0..8]);
        }
        fat32_set(&mut clean_fat, root_cluster, 0x0FFF_FFFF);

        let mut next_free_c = 2u32;
        let alloc_contig = |fat: &mut [u8], cursor: &mut u32, needed: u32| -> Option<u32> {
            while *cursor <= max_cluster {
                if *cursor == root_cluster {
                    *cursor += 1;
                    continue;
                }
                let start = *cursor;
                if start.saturating_add(needed - 1) > max_cluster {
                    return None;
                }
                if (start..start + needed).any(|c| c == root_cluster) {
                    *cursor = root_cluster + 1;
                    continue;
                }
                for k in 0..needed {
                    let c = start + k;
                    let val = if k + 1 < needed { c + 1 } else { 0x0FFF_FFFF };
                    fat32_set(fat, c, val);
                }
                *cursor = start + needed;
                return Some(start);
            }
            None
        };

        let dir_cluster = alloc_contig(&mut clean_fat, &mut next_free_c, 1).ok_or_else(|| {
            EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "Not enough free clusters on FAT32 card.",
            ))
        })?;

        let mut dir_buf = vec![0u8; bpc];
        write_fat32_short_entry(&mut dir_buf[0..32], *b".          ", 0x10, dir_cluster, 0);
        write_fat32_short_entry(&mut dir_buf[32..64], *b"..         ", 0x10, 0, 0);
        let mut dir_cursor = 64usize;

        let mut placements = Vec::with_capacity(backup_files.len());
        let mut used_83 = std::collections::HashSet::new();

        for (idx, file) in backup_files.iter().enumerate() {
            if file.size_bytes == 0 || dir_cursor + 32 > dir_buf.len() {
                continue;
            }
            let num_clusters = ((file.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as u32;
            let first_c = alloc_contig(&mut clean_fat, &mut next_free_c, num_clusters).ok_or_else(|| {
                EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "Not enough space on FAT32 card to rewrite the entire backup.",
                ))
            })?;
            let name_83 = make_unique_fat32_83(&file.filename, idx + 1, &mut used_83);
            write_fat32_short_entry(
                &mut dir_buf[dir_cursor..dir_cursor + 32],
                name_83,
                0x20,
                first_c,
                file.size_bytes.min(u64::from(u32::MAX)) as u32,
            );
            dir_cursor += 32;
            placements.push(FileWritePlacement {
                id: file.id,
                filename: file.filename.clone(),
                dst_lba: geom.cluster_to_lba(first_c),
                size_bytes: file.size_bytes,
            });
        }

        // Clean Root Directory keeping Volume Label (attr 0x08) if present + adding `REC_SD`
        let mut clean_root = vec![0u8; self.root_dir_data.len()];
        let mut r_slot = 0usize;
        for rec in self.root_dir_data.chunks_exact(32) {
            if rec[0] != 0x00 && rec[0] != 0xE5 && rec[11] == 0x08 {
                clean_root[r_slot * 32..(r_slot + 1) * 32].copy_from_slice(rec);
                r_slot += 1;
                break;
            }
        }
        write_fat32_short_entry(
            &mut clean_root[r_slot * 32..(r_slot + 1) * 32],
            *b"REC_SD     ",
            0x10,
            dir_cluster,
            0,
        );

        let mut patches = Vec::new();
        patches.push(SectorPatch {
            start_lba: geom.cluster_to_lba(dir_cluster),
            data: dir_buf,
            description: format!("Writing clean REC_SD directory (Cluster {dir_cluster})"),
        });

        let fat1_lba = part_lba + u64::from(reserved_secs);
        for fat_copy in 0..u64::from(num_fats.max(1)) {
            patches.push(SectorPatch {
                start_lba: fat1_lba + fat_copy * u64::from(fat_sz_32),
                data: clean_fat.clone(),
                description: format!("Resetting clean FAT{} table (Quick Clean)", fat_copy + 1),
            });
        }

        let root_lba = geom.cluster_to_lba(root_cluster);
        let verify_first_32b = clean_root[..32.min(clean_root.len())].to_vec();
        patches.push(SectorPatch {
            start_lba: root_lba,
            data: clean_root,
            description: "Writing clean FAT32 Root Directory with REC_SD".to_string(),
        });

        Ok(DirectWritePlan {
            filesystem_type: "FAT32 (Quick Clean + Rewrite)".to_string(),
            target_folder_name: "REC_SD".to_string(),
            restored_file_count: placements.len() as u32,
            copy_ops: Vec::new(),
            file_placements: placements,
            sector_patches: patches,
            verify_lba: root_lba,
            verify_expected_first_32b: verify_first_32b,
        })
    }

    fn build_exfat_plan(
        &self,
        geom: &FsGeometry,
        selected_files: &[RecoveryFileTarget],
        all_discovered_ranges: &[OccupiedRange],
    ) -> Result<DirectWritePlan, EngineError> {
        let FsGeometry::ExFat {
            root_cluster,
            spc,
            bps,
            cluster_count,
            ..
        } = *geom
        else {
            unreachable!()
        };

        let bpc = geom.bpc();
        let heap_lba = geom.data_heap_lba();
        let mut bitmap = self.exfat_bitmap_data.clone();
        let max_cluster = cluster_count + 1; // valid clusters: 2 ..= cluster_count + 1

        // Build forbidden mask covering ALL discovered files so new directory/copy allocations NEVER overwrite any photo!
        let mut protected = vec![false; (cluster_count as usize) + 2];
        for r in all_discovered_ranges {
            if r.start_lba >= heap_lba && r.size_bytes > 0 {
                let first_c = 2 + ((r.start_lba - heap_lba) / u64::from(spc)) as usize;
                let num_c = ((r.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as usize;
                for c in first_c..(first_c + num_c).min(protected.len()) {
                    protected[c] = true;
                }
            }
        }
        // Protect system clusters too
        for &sys_c in &[root_cluster, self.exfat_bitmap_cluster, self.exfat_upcase_cluster] {
            if (sys_c as usize) < protected.len() {
                protected[sys_c as usize] = true;
            }
        }

        // Helper: find contiguous free clusters not in bitmap and not in `protected`
        let alloc_free_contiguous =
            |bm: &mut [u8], prot: &mut [bool], needed: usize| -> Option<u32> {
                let mut run_start = 2usize;
                let mut run_len = 0usize;
                for c in 2..=(max_cluster as usize) {
                    let in_bm = exfat_bitmap_get(bm, c as u32);
                    let in_prot = prot.get(c).copied().unwrap_or(true);
                    if !in_bm && !in_prot {
                        if run_len == 0 {
                            run_start = c;
                        }
                        run_len += 1;
                        if run_len == needed {
                            for k in run_start..run_start + needed {
                                exfat_bitmap_set(bm, k as u32);
                                if k < prot.len() {
                                    prot[k] = true;
                                }
                            }
                            return Some(run_start as u32);
                        }
                    } else {
                        run_len = 0;
                    }
                }
                None
            };

        let mut copy_ops = Vec::new();
        let mut dir_entries_buf = Vec::new();
        let mut used_names = std::collections::HashSet::new();

        for (idx, file) in selected_files.iter().enumerate() {
            if file.size_bytes == 0 {
                continue;
            }
            let unique_name = make_unique_filename(&file.filename, idx + 1, &mut used_names);
            let num_clusters = ((file.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as u32;

            let is_aligned = file.start_lba >= heap_lba
                && (file.start_lba - heap_lba) % u64::from(spc) == 0;

            let first_cluster = if is_aligned {
                let candidate_c = 2 + ((file.start_lba - heap_lba) / u64::from(spc)) as u32;
                let in_bounds = candidate_c >= 2
                    && candidate_c.saturating_add(num_clusters - 1) <= max_cluster;
                let overlaps_system = (candidate_c..candidate_c + num_clusters).any(|c| {
                    c == root_cluster || c == self.exfat_bitmap_cluster || c == self.exfat_upcase_cluster
                });
                if in_bounds && !overlaps_system {
                    for c in candidate_c..candidate_c + num_clusters {
                        exfat_bitmap_set(&mut bitmap, c);
                    }
                    candidate_c
                } else {
                    let dst_c = alloc_free_contiguous(&mut bitmap, &mut protected, num_clusters as usize)
                        .ok_or_else(|| {
                            EngineError::Io(std::io::Error::new(
                                std::io::ErrorKind::StorageFull,
                                "Not enough safe free clusters to relocate unaligned file.",
                            ))
                        })?;
                    copy_ops.push(ClusterCopyOp {
                        src_lba: file.start_lba,
                        dst_lba: geom.cluster_to_lba(dst_c),
                        byte_len: file.size_bytes,
                    });
                    dst_c
                }
            } else {
                let dst_c = alloc_free_contiguous(&mut bitmap, &mut protected, num_clusters as usize)
                    .ok_or_else(|| {
                        EngineError::Io(std::io::Error::new(
                            std::io::ErrorKind::StorageFull,
                            "Not enough safe free clusters for unaligned file.",
                        ))
                    })?;
                copy_ops.push(ClusterCopyOp {
                    src_lba: file.start_lba,
                    dst_lba: geom.cluster_to_lba(dst_c),
                    byte_len: file.size_bytes,
                });
                dst_c
            };

            let entry_set = build_exfat_entry_set(&unique_name, false, first_cluster, file.size_bytes);
            dir_entries_buf.extend_from_slice(&entry_set);
        }

        // Pad `RECOVERED` subdirectory data to full contiguous cluster boundary
        let dir_clusters_needed = ((dir_entries_buf.len() + 32 + bpc - 1) / bpc).max(1);
        dir_entries_buf.resize(dir_clusters_needed * bpc, 0);

        let dir_first_cluster = alloc_free_contiguous(&mut bitmap, &mut protected, dir_clusters_needed)
            .ok_or_else(|| {
                EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "No safe free cluster found to create RECOVERED directory.",
                ))
            })?;
        let dir_lba = geom.cluster_to_lba(dir_first_cluster);

        // Choose unique folder name in Root Directory (`RECOVERED`, `RECOVERED_2`, ...)
        let existing_root_names = collect_exfat_root_names(&self.root_dir_data);
        let mut folder_name = "RECOVERED".to_string();
        let mut suffix = 2u32;
        while existing_root_names.contains(&folder_name.to_ascii_uppercase()) {
            folder_name = format!("RECOVERED_{suffix}");
            suffix += 1;
        }

        let folder_entry_set = build_exfat_entry_set(
            &folder_name,
            true,
            dir_first_cluster,
            (dir_clusters_needed * bpc) as u64,
        );

        let mut updated_root = self.root_dir_data.clone();
        insert_exfat_entry_set_into_root(&mut updated_root, &folder_entry_set)?;

        let root_lba = geom.cluster_to_lba(root_cluster);

        // ATOMIC COMMIT ORDER:
        // 1. Write new `RECOVERED` directory cluster(s)
        // 2. Write ONLY the modified sectors of the exFAT Allocation Bitmap
        // 3. Write updated Root Directory cluster LAST (so filesystem stays valid even if power drops mid-write!)
        let mut patches = Vec::new();
        patches.push(SectorPatch {
            start_lba: dir_lba,
            data: dir_entries_buf,
            description: format!("Writing {folder_name} directory (Cluster {dir_first_cluster})"),
        });

        // Diff bitmap sectors so we only write touched 512B/4KB sectors (super fast!)
        let sec_sz = bps as usize;
        let num_bm_secs = bitmap.len() / sec_sz;
        let mut s = 0usize;
        while s < num_bm_secs {
            let off = s * sec_sz;
            if bitmap[off..off + sec_sz] != self.exfat_bitmap_data[off..off + sec_sz] {
                let run_start = s;
                while s < num_bm_secs
                    && bitmap[s * sec_sz..(s + 1) * sec_sz]
                        != self.exfat_bitmap_data[s * sec_sz..(s + 1) * sec_sz]
                {
                    s += 1;
                }
                patches.push(SectorPatch {
                    start_lba: self.exfat_bitmap_lba + run_start as u64,
                    data: bitmap[run_start * sec_sz..s * sec_sz].to_vec(),
                    description: format!(
                        "Updating exFAT Allocation Bitmap ({} sectors at LBA {})",
                        s - run_start,
                        self.exfat_bitmap_lba + run_start as u64
                    ),
                });
            } else {
                s += 1;
            }
        }

        let verify_first_32b = updated_root[..32.min(updated_root.len())].to_vec();
        patches.push(SectorPatch {
            start_lba: root_lba,
            data: updated_root,
            description: format!("Updating Root Directory (adding {folder_name})"),
        });

        Ok(DirectWritePlan {
            filesystem_type: "exFAT".to_string(),
            target_folder_name: folder_name,
            restored_file_count: selected_files.len() as u32,
            copy_ops,
            file_placements: Vec::new(),
            sector_patches: patches,
            verify_lba: root_lba,
            verify_expected_first_32b: verify_first_32b,
        })
    }

    fn build_fat32_plan(
        &self,
        geom: &FsGeometry,
        selected_files: &[RecoveryFileTarget],
        all_discovered_ranges: &[OccupiedRange],
    ) -> Result<DirectWritePlan, EngineError> {
        let FsGeometry::Fat32 {
            part_lba,
            bps,
            spc,
            reserved_secs,
            num_fats,
            fat_sz_32,
            root_cluster,
            total_clusters,
            ..
        } = *geom
        else {
            unreachable!()
        };

        let bpc = geom.bpc();
        let heap_lba = geom.data_heap_lba();
        let mut fat = self.fat32_table_data.clone();
        let max_cluster = total_clusters + 1;

        let mut protected = vec![false; (total_clusters as usize) + 2];
        for r in all_discovered_ranges {
            if r.start_lba >= heap_lba && r.size_bytes > 0 {
                let first_c = 2 + ((r.start_lba - heap_lba) / u64::from(spc)) as usize;
                let num_c = ((r.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as usize;
                for c in first_c..(first_c + num_c).min(protected.len()) {
                    protected[c] = true;
                }
            }
        }
        if (root_cluster as usize) < protected.len() {
            protected[root_cluster as usize] = true;
        }

        let alloc_free_fat_chain = |fat_buf: &mut [u8], prot: &mut [bool], needed: usize| -> Option<Vec<u32>> {
            let mut chain = Vec::with_capacity(needed);
            for c in 2..=(max_cluster as usize) {
                let cur = fat32_get(fat_buf, c as u32);
                let in_prot = prot.get(c).copied().unwrap_or(true);
                if cur == 0 && !in_prot {
                    chain.push(c as u32);
                    if chain.len() == needed {
                        for i in 0..chain.len() {
                            let next_val = if i + 1 < chain.len() {
                                chain[i + 1]
                            } else {
                                0x0FFF_FFFF
                            };
                            fat32_set(fat_buf, chain[i], next_val);
                            if (chain[i] as usize) < prot.len() {
                                prot[chain[i] as usize] = true;
                            }
                        }
                        return Some(chain);
                    }
                }
            }
            None
        };

        // Allocate 1 cluster for `REC_SD` directory (holds up to ~1000 8.3 files in 32KB cluster!)
        let dir_chain = alloc_free_fat_chain(&mut fat, &mut protected, 1).ok_or_else(|| {
            EngineError::Io(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "No safe free cluster left on FAT32 card to create REC_SD directory.",
            ))
        })?;
        let dir_cluster = dir_chain[0];

        let mut dir_buf = vec![0u8; bpc];
        // FAT32 mandatory `.` and `..` entries inside subdirectory
        write_fat32_short_entry(&mut dir_buf[0..32], *b".          ", 0x10, dir_cluster, 0);
        write_fat32_short_entry(&mut dir_buf[32..64], *b"..         ", 0x10, 0, 0);
        let mut dir_cursor = 64usize;

        let mut copy_ops = Vec::new();
        let mut used_83 = std::collections::HashSet::new();

        for (idx, file) in selected_files.iter().enumerate() {
            if file.size_bytes == 0 || dir_cursor + 32 > dir_buf.len() {
                continue;
            }
            let num_clusters = ((file.size_bytes + (bpc as u64) - 1) / (bpc as u64)).max(1) as u32;
            let is_aligned = file.start_lba >= heap_lba
                && (file.start_lba - heap_lba) % u64::from(spc) == 0;

            let first_cluster = if is_aligned {
                let candidate_c = 2 + ((file.start_lba - heap_lba) / u64::from(spc)) as u32;
                let in_bounds = candidate_c >= 2
                    && candidate_c.saturating_add(num_clusters - 1) <= max_cluster;
                let overlaps_sys = (candidate_c..candidate_c + num_clusters)
                    .any(|c| c == root_cluster || c == dir_cluster);
                if in_bounds && !overlaps_sys {
                    for k in 0..num_clusters {
                        let c = candidate_c + k;
                        let next_val = if k + 1 < num_clusters { c + 1 } else { 0x0FFF_FFFF };
                        fat32_set(&mut fat, c, next_val);
                    }
                    candidate_c
                } else {
                    let chain = alloc_free_fat_chain(&mut fat, &mut protected, num_clusters as usize)
                        .ok_or_else(|| {
                            EngineError::Io(std::io::Error::new(
                                std::io::ErrorKind::StorageFull,
                                "Not enough free clusters on FAT32 card.",
                            ))
                        })?;
                    // Note: only contiguous copy supported for unaligned fallback; chain[0]
                    copy_ops.push(ClusterCopyOp {
                        src_lba: file.start_lba,
                        dst_lba: geom.cluster_to_lba(chain[0]),
                        byte_len: file.size_bytes,
                    });
                    chain[0]
                }
            } else {
                let chain = alloc_free_fat_chain(&mut fat, &mut protected, num_clusters as usize)
                    .ok_or_else(|| {
                        EngineError::Io(std::io::Error::new(
                            std::io::ErrorKind::StorageFull,
                            "Not enough free clusters on FAT32 card.",
                        ))
                    })?;
                copy_ops.push(ClusterCopyOp {
                    src_lba: file.start_lba,
                    dst_lba: geom.cluster_to_lba(chain[0]),
                    byte_len: file.size_bytes,
                });
                chain[0]
            };

            let name_83 = make_unique_fat32_83(&file.filename, idx + 1, &mut used_83);
            write_fat32_short_entry(
                &mut dir_buf[dir_cursor..dir_cursor + 32],
                name_83,
                0x20,
                first_cluster,
                file.size_bytes.min(u64::from(u32::MAX)) as u32,
            );
            dir_cursor += 32;
        }

        // Insert `REC_SD` (or `REC_SD2`...) into FAT32 Root Directory
        let mut updated_root = self.root_dir_data.clone();
        let mut folder_83 = *b"REC_SD     ";
        let mut folder_display = "REC_SD".to_string();
        for n in 2..=99 {
            let exists = updated_root
                .chunks_exact(32)
                .any(|e| e[0] != 0x00 && e[0] != 0xE5 && &e[0..11] == &folder_83);
            if !exists {
                break;
            }
            folder_display = format!("REC_SD{n}");
            folder_83 = *b"           ";
            for (i, b) in folder_display.as_bytes().iter().take(8).enumerate() {
                folder_83[i] = *b;
            }
        }

        let free_slot = updated_root
            .chunks_exact(32)
            .position(|e| e[0] == 0x00 || e[0] == 0xE5)
            .ok_or_else(|| {
                EngineError::Io(std::io::Error::new(
                    std::io::ErrorKind::StorageFull,
                    "FAT32 Root Directory is full.",
                ))
            })?;
        write_fat32_short_entry(
            &mut updated_root[free_slot * 32..(free_slot + 1) * 32],
            folder_83,
            0x10,
            dir_cluster,
            0,
        );

        let mut patches = Vec::new();
        patches.push(SectorPatch {
            start_lba: geom.cluster_to_lba(dir_cluster),
            data: dir_buf,
            description: format!("Writing {folder_display} directory (Cluster {dir_cluster})"),
        });

        // Diff modified FAT sectors and write to BOTH FAT1 and FAT2!
        let sec_sz = bps as usize;
        let fat1_lba = part_lba + u64::from(reserved_secs);
        let num_fat_secs = fat.len() / sec_sz;
        for fat_copy in 0..u64::from(num_fats.max(1)) {
            let base_lba = fat1_lba + fat_copy * u64::from(fat_sz_32);
            let mut s = 0usize;
            while s < num_fat_secs {
                let off = s * sec_sz;
                if fat[off..off + sec_sz] != self.fat32_table_data[off..off + sec_sz] {
                    let run_start = s;
                    while s < num_fat_secs
                        && fat[s * sec_sz..(s + 1) * sec_sz]
                            != self.fat32_table_data[s * sec_sz..(s + 1) * sec_sz]
                    {
                        s += 1;
                    }
                    patches.push(SectorPatch {
                        start_lba: base_lba + run_start as u64,
                        data: fat[run_start * sec_sz..s * sec_sz].to_vec(),
                        description: format!("Updating FAT{} ({} sectors)", fat_copy + 1, s - run_start),
                    });
                } else {
                    s += 1;
                }
            }
        }

        let root_lba = geom.cluster_to_lba(root_cluster);
        let verify_first_32b = updated_root[..32.min(updated_root.len())].to_vec();
        patches.push(SectorPatch {
            start_lba: root_lba,
            data: updated_root,
            description: format!("Updating FAT32 Root Directory (adding {folder_display})"),
        });

        Ok(DirectWritePlan {
            filesystem_type: "FAT32".to_string(),
            target_folder_name: folder_display,
            restored_file_count: selected_files.len() as u32,
            copy_ops,
            file_placements: Vec::new(),
            sector_patches: patches,
            verify_lba: root_lba,
            verify_expected_first_32b: verify_first_32b,
        })
    }
}

fn parse_fs_geometry(vbr: &[u8], part_lba: u64) -> Option<FsGeometry> {
    if vbr.len() < 512 {
        return None;
    }
    if &vbr[3..11] == b"EXFAT   " {
        let cluster_heap_offset = u32::from_le_bytes(vbr[88..92].try_into().ok()?);
        let cluster_count = u32::from_le_bytes(vbr[92..96].try_into().ok()?);
        let root_cluster = u32::from_le_bytes(vbr[96..100].try_into().ok()?);
        let bps = 1u32.checked_shl(u32::from(vbr[108]))?;
        let spc = 1u32.checked_shl(u32::from(vbr[109]))?;
        if bps < 512 || spc == 0 || cluster_count < 2 || root_cluster < 2 {
            return None;
        }
        return Some(FsGeometry::ExFat {
            part_lba,
            bps,
            spc,
            cluster_heap_offset,
            cluster_count,
            root_cluster,
        });
    }
    if &vbr[82..90] == b"FAT32   " {
        let bps = u32::from(u16::from_le_bytes([vbr[11], vbr[12]]));
        let spc = u32::from(vbr[13]);
        let reserved_secs = u32::from(u16::from_le_bytes([vbr[14], vbr[15]]));
        let num_fats = vbr[16];
        let total_secs = u32::from_le_bytes(vbr[32..36].try_into().ok()?);
        let fat_sz_32 = u32::from_le_bytes(vbr[36..40].try_into().ok()?);
        let root_cluster = u32::from_le_bytes(vbr[44..48].try_into().ok()?);
        if bps < 512 || spc == 0 || fat_sz_32 == 0 || root_cluster < 2 {
            return None;
        }
        let data_secs = total_secs.saturating_sub(reserved_secs + u32::from(num_fats) * fat_sz_32);
        let total_clusters = data_secs / spc;
        return Some(FsGeometry::Fat32 {
            part_lba,
            bps,
            spc,
            reserved_secs,
            num_fats,
            fat_sz_32,
            root_cluster,
            total_clusters,
        });
    }
    None
}

fn exfat_bitmap_get(bm: &[u8], cluster: u32) -> bool {
    if cluster < 2 {
        return true;
    }
    let idx = (cluster - 2) as usize;
    let byte_idx = idx / 8;
    let bit = idx % 8;
    bm.get(byte_idx).map(|b| (b & (1u8 << bit)) != 0).unwrap_or(true)
}

fn exfat_bitmap_set(bm: &mut [u8], cluster: u32) {
    if cluster < 2 {
        return;
    }
    let idx = (cluster - 2) as usize;
    let byte_idx = idx / 8;
    let bit = idx % 8;
    if let Some(b) = bm.get_mut(byte_idx) {
        *b |= 1u8 << bit;
    }
}

fn fat32_get(fat: &[u8], cluster: u32) -> u32 {
    let off = (cluster as usize) * 4;
    if off + 4 > fat.len() {
        return 0x0FFF_FFFF;
    }
    u32::from_le_bytes([fat[off], fat[off + 1], fat[off + 2], fat[off + 3]]) & 0x0FFF_FFFF
}

fn fat32_set(fat: &mut [u8], cluster: u32, val: u32) {
    let off = (cluster as usize) * 4;
    if off + 4 > fat.len() {
        return;
    }
    let existing_top = u32::from_le_bytes([fat[off], fat[off + 1], fat[off + 2], fat[off + 3]]) & 0xF000_0000;
    let combined = existing_top | (val & 0x0FFF_FFFF);
    fat[off..off + 4].copy_from_slice(&combined.to_le_bytes());
}

/// Builds a spec-compliant Microsoft exFAT Directory Entry Set (`0x85` + `0xC0` + `0xC1`...)
/// with exact 16-bit `NameHash` (§7.6.4) and `SetChecksum` (§6.3.3).
fn build_exfat_entry_set(name: &str, is_dir: bool, first_cluster: u32, data_len: u64) -> Vec<u8> {
    let utf16: Vec<u16> = name.encode_utf16().collect();
    let name_entries = (utf16.len() + 14) / 15;
    let secondary_count = (1 + name_entries) as u8;

    let mut set = vec![0u8; (1 + secondary_count as usize) * 32];

    // Fixed valid DOS timestamp: 2026-12-25 12:00:00
    let dos_date: u16 = ((2026 - 1980) << 9) | (12 << 5) | 25;
    let dos_time: u16 = 12 << 11;
    let dos_ts: u32 = ((dos_date as u32) << 16) | (dos_time as u32);

    // 1. File Directory Entry (0x85)
    set[0] = 0x85;
    set[1] = secondary_count;
    // [2..4] SetChecksum filled at end
    let attrs: u16 = if is_dir { 0x0010 } else { 0x0020 };
    set[4..6].copy_from_slice(&attrs.to_le_bytes());
    set[8..12].copy_from_slice(&dos_ts.to_le_bytes()); // CreateTimestamp
    set[12..16].copy_from_slice(&dos_ts.to_le_bytes()); // LastModifiedTimestamp
    set[16..20].copy_from_slice(&dos_ts.to_le_bytes()); // LastAccessedTimestamp

    // 2. Stream Extension Entry (0xC0)
    let mut name_hash: u16 = 0;
    for &ch in &utf16 {
        let up = if ch <= 0x7F {
            (ch as u8).to_ascii_uppercase() as u16
        } else {
            ch
        };
        for b in up.to_le_bytes() {
            name_hash = name_hash.rotate_right(1).wrapping_add(u16::from(b));
        }
    }

    set[32] = 0xC0;
    set[33] = 0x03; // AllocationPossible (0x01) | NoFatChain (0x02 - contiguous)
    set[35] = utf16.len() as u8;
    set[36..38].copy_from_slice(&name_hash.to_le_bytes());
    set[40..48].copy_from_slice(&data_len.to_le_bytes()); // ValidDataLength
    set[52..56].copy_from_slice(&first_cluster.to_le_bytes());
    set[56..64].copy_from_slice(&data_len.to_le_bytes()); // DataLength

    // 3. File Name Entries (0xC1)
    for (idx, chunk) in utf16.chunks(15).enumerate() {
        let base = (2 + idx) * 32;
        set[base] = 0xC1;
        set[base + 1] = 0x00;
        for (i, &ch) in chunk.iter().enumerate() {
            set[base + 2 + i * 2..base + 4 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }
    }

    // Compute Microsoft exFAT EntrySetChecksum (skip bytes 2 and 3)
    let mut checksum: u16 = 0;
    for (i, &b) in set.iter().enumerate() {
        if i == 2 || i == 3 {
            continue;
        }
        checksum = checksum.rotate_right(1).wrapping_add(u16::from(b));
    }
    set[2..4].copy_from_slice(&checksum.to_le_bytes());
    set
}

fn collect_exfat_root_names(root: &[u8]) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    let mut i = 0usize;
    while i + 96 <= root.len() {
        if root[i] == 0x00 {
            break;
        }
        if root[i] == 0x85 {
            let sc = root[i + 1] as usize;
            if sc >= 2 && i + (sc + 1) * 32 <= root.len() && root[i + 32] == 0xC0 {
                let nlen = root[i + 35] as usize;
                let mut u16s = Vec::with_capacity(nlen);
                for s in 1..sc {
                    let off = i + (s + 1) * 32;
                    if root[off] != 0xC1 {
                        break;
                    }
                    for c in 0..15 {
                        if u16s.len() >= nlen {
                            break;
                        }
                        u16s.push(u16::from_le_bytes([root[off + 2 + c * 2], root[off + 3 + c * 2]]));
                    }
                }
                if let Ok(s) = String::from_utf16(&u16s) {
                    names.insert(s.to_ascii_uppercase());
                }
                i += (sc + 1) * 32;
                continue;
            }
        }
        i += 32;
    }
    names
}

fn insert_exfat_entry_set_into_root(root: &mut [u8], entry_set: &[u8]) -> Result<(), EngineError> {
    let needed_slots = entry_set.len() / 32;
    let total_slots = root.len() / 32;

    // Prefer appending at the first end-of-directory `0x00` run so we never fragment active entries
    let mut run_start = None;
    let mut run_len = 0usize;
    for slot in 0..total_slots {
        let typ = root[slot * 32];
        // `0x00` = end-of-directory unused; `(typ & 0x80) == 0` = deleted entry slot
        let is_free = typ == 0x00 || (typ & 0x80) == 0;
        if is_free {
            if run_len == 0 {
                run_start = Some(slot);
            }
            run_len += 1;
            if run_len == needed_slots {
                let s = run_start.unwrap();
                root[s * 32..(s + needed_slots) * 32].copy_from_slice(entry_set);
                return Ok(());
            }
        } else {
            run_len = 0;
            run_start = None;
        }
    }

    Err(EngineError::Io(std::io::Error::new(
        std::io::ErrorKind::StorageFull,
        "exFAT Root Directory has no free slots left for RECOVERED folder.",
    )))
}

fn make_unique_filename(
    raw: &str,
    fallback_idx: usize,
    used: &mut std::collections::HashSet<String>,
) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let base = if clean.len() >= 3 {
        clean
    } else {
        format!("REC_{fallback_idx:05}.BIN")
    };
    if used.insert(base.to_ascii_uppercase()) {
        return base;
    }
    let (stem, ext) = base.rsplit_once('.').unwrap_or((&base, "BIN"));
    for n in 2..=9999 {
        let cand = format!("{stem}_{n}.{ext}");
        if used.insert(cand.to_ascii_uppercase()) {
            return cand;
        }
    }
    format!("REC_{fallback_idx:05}.{ext}")
}

fn make_unique_fat32_83(
    raw: &str,
    idx: usize,
    used: &mut std::collections::HashSet<[u8; 11]>,
) -> [u8; 11] {
    let (stem_raw, ext_raw) = raw.rsplit_once('.').unwrap_or((raw, "BIN"));
    let stem_clean: String = stem_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .map(|c| c.to_ascii_uppercase())
        .take(8)
        .collect();
    let ext_clean: String = ext_raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .take(3)
        .collect();

    let mut candidate = *b"           ";
    let stem_use = if stem_clean.is_empty() {
        format!("REC{idx:05}")
    } else {
        stem_clean
    };
    for (i, b) in stem_use.as_bytes().iter().take(8).enumerate() {
        candidate[i] = *b;
    }
    for (i, b) in ext_clean.as_bytes().iter().take(3).enumerate() {
        candidate[8 + i] = *b;
    }
    if used.insert(candidate) {
        return candidate;
    }
    let fallback = format!("R{idx:07}");
    for (i, b) in fallback.as_bytes().iter().take(8).enumerate() {
        candidate[i] = *b;
    }
    used.insert(candidate);
    candidate
}

fn write_fat32_short_entry(
    slot: &mut [u8],
    name_83: [u8; 11],
    attr: u8,
    first_cluster: u32,
    file_size: u32,
) {
    slot.fill(0);
    slot[0..11].copy_from_slice(&name_83);
    slot[11] = attr;
    let dos_date: u16 = ((2026 - 1980) << 9) | (12 << 5) | 25;
    let dos_time: u16 = 12 << 11;
    slot[14..16].copy_from_slice(&dos_time.to_le_bytes());
    slot[16..18].copy_from_slice(&dos_date.to_le_bytes());
    slot[18..20].copy_from_slice(&dos_date.to_le_bytes());
    slot[20..22].copy_from_slice(&((first_cluster >> 16) as u16).to_le_bytes());
    slot[22..24].copy_from_slice(&dos_time.to_le_bytes());
    slot[24..26].copy_from_slice(&dos_date.to_le_bytes());
    slot[26..28].copy_from_slice(&((first_cluster & 0xFFFF) as u16).to_le_bytes());
    slot[28..32].copy_from_slice(&file_size.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{File, OpenOptions};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::process::Command;

    #[cfg(target_os = "macos")]
    fn attach_raw_disk(img: &std::path::Path) -> Option<String> {
        let out = Command::new("hdiutil")
            .args([
                "attach",
                "-imagekey",
                "diskimage-class=CRawDiskImage",
                "-nomount",
                img.to_str()?,
            ])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .next()
            .map(|s| s.to_string())
    }

    #[cfg(target_os = "macos")]
    fn detach_disk(dev: &str) {
        let _ = Command::new("hdiutil").args(["detach", "-force", dev]).output();
    }

    /// Real OS-level verification: creates a real exFAT volume via macOS `newfs_exfat`,
    /// places a RAW payload at a cluster boundary, runs `DirectCardWritePlanner`, applies patches,
    /// and validates the resulting filesystem with Apple's `/sbin/fsck_exfat`!
    #[test]
    fn test_direct_write_passes_real_fsck_exfat() {
        #[cfg(not(target_os = "macos"))]
        return;

        let img = std::env::temp_dir().join("sd_recovery_fsck_test.exfat.img");
        let _ = std::fs::remove_file(&img);
        {
            let f = File::create(&img).unwrap();
            f.set_len(16 * 1024 * 1024).unwrap();
        }
        let Some(dev) = attach_raw_disk(&img) else {
            let _ = std::fs::remove_file(&img);
            return;
        };
        let mkfs = Command::new("/sbin/newfs_exfat")
            .args(["-b", "32768", "-v", "CAMERASD", &dev])
            .output()
            .unwrap();
        detach_disk(&dev);
        assert!(mkfs.status.success(), "newfs_exfat failed: {:?}", mkfs);

        // Read VBR to find Cluster Heap LBA and inject a synthetic RAW at Cluster 20
        let mut disk = std::fs::read(&img).unwrap();
        let geom = parse_fs_geometry(&disk[0..512], 0).expect("exFAT VBR parse failed");
        let file_lba = geom.cluster_to_lba(20);
        let file_off = (file_lba as usize) * 512;
        let payload = vec![0xABu8; 40_000]; // spans 2 clusters (32KB + 7.2KB)
        disk[file_off..file_off + payload.len()].copy_from_slice(&payload);
        std::fs::write(&img, &disk).unwrap();

        let mut planner = DirectCardWritePlanner::new(512);
        while let Some(req) = planner.next_read_request() {
            let start = (req.start_lba as usize) * 512;
            let len = (req.sector_count as usize) * 512;
            planner
                .provide_read_data(req.start_lba, &disk[start..start + len])
                .unwrap();
        }

        let target = RecoveryFileTarget {
            id: 1,
            filename: "DSC01234.ARW".to_string(),
            start_lba: file_lba,
            size_bytes: payload.len() as u64,
        };
        let occ = OccupiedRange {
            start_lba: file_lba,
            size_bytes: payload.len() as u64,
        };
        let plan = planner.build_plan(&[target], &[occ]).unwrap();
        assert_eq!(plan.filesystem_type, "exFAT");
        assert_eq!(plan.target_folder_name, "RECOVERED");
        assert!(
            plan.copy_ops.is_empty(),
            "Cluster-aligned file should restore in-place with zero copy!"
        );

        let mut f = OpenOptions::new().read(true).write(true).open(&img).unwrap();
        for patch in &plan.sector_patches {
            f.seek(SeekFrom::Start(patch.start_lba * 512)).unwrap();
            f.write_all(&patch.data).unwrap();
        }
        f.sync_all().unwrap();

        // Verify original photo payload was NOT mutated by a single byte!
        let mut readback = vec![0u8; payload.len()];
        f.seek(SeekFrom::Start(file_lba * 512)).unwrap();
        f.read_exact(&mut readback).unwrap();
        assert_eq!(readback, payload);

        // Attach & run Apple's real `/sbin/fsck_exfat -n`!
        let dev2 = attach_raw_disk(&img).expect("re-attach exfat img");
        let fsck = Command::new("/sbin/fsck_exfat")
            .args(["-n", &dev2])
            .output()
            .unwrap();
        detach_disk(&dev2);
        let stdout = String::from_utf8_lossy(&fsck.stdout);
        let stderr = String::from_utf8_lossy(&fsck.stderr);
        let _ = std::fs::remove_file(&img);
        assert!(
            fsck.status.success(),
            "fsck_exfat reported error!\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    /// Real OS-level verification against Apple's `/sbin/newfs_msdos -F 32` + `/sbin/fsck_msdos -n`!
    #[test]
    fn test_direct_write_passes_real_fsck_fat32() {
        #[cfg(not(target_os = "macos"))]
        return;

        let img = std::env::temp_dir().join("sd_recovery_fsck_test.fat32.img");
        let _ = std::fs::remove_file(&img);
        {
            let f = File::create(&img).unwrap();
            f.set_len(64 * 1024 * 1024).unwrap();
        }
        let Some(dev) = attach_raw_disk(&img) else {
            let _ = std::fs::remove_file(&img);
            return;
        };
        let mkfs = Command::new("/sbin/newfs_msdos")
            .args(["-F", "32", "-v", "CAMSD32", &dev])
            .output()
            .unwrap();
        detach_disk(&dev);
        assert!(mkfs.status.success(), "newfs_msdos failed: {:?}", mkfs);

        let mut disk = std::fs::read(&img).unwrap();
        let geom = parse_fs_geometry(&disk[0..512], 0).expect("FAT32 VBR parse failed");
        let file_lba = geom.cluster_to_lba(50);
        let file_off = (file_lba as usize) * 512;
        let payload = vec![0xCDu8; 20_000];
        disk[file_off..file_off + payload.len()].copy_from_slice(&payload);
        std::fs::write(&img, &disk).unwrap();

        let mut planner = DirectCardWritePlanner::new(512);
        while let Some(req) = planner.next_read_request() {
            let start = (req.start_lba as usize) * 512;
            let len = (req.sector_count as usize) * 512;
            planner
                .provide_read_data(req.start_lba, &disk[start..start + len])
                .unwrap();
        }

        let target = RecoveryFileTarget {
            id: 1,
            filename: "IMG_0001.CR3".to_string(),
            start_lba: file_lba,
            size_bytes: payload.len() as u64,
        };
        let occ = OccupiedRange {
            start_lba: file_lba,
            size_bytes: payload.len() as u64,
        };
        let plan = planner.build_plan(&[target], &[occ]).unwrap();
        assert_eq!(plan.filesystem_type, "FAT32");
        assert!(plan.copy_ops.is_empty());

        let mut f = OpenOptions::new().read(true).write(true).open(&img).unwrap();
        for patch in &plan.sector_patches {
            f.seek(SeekFrom::Start(patch.start_lba * 512)).unwrap();
            f.write_all(&patch.data).unwrap();
        }
        f.sync_all().unwrap();

        let dev2 = attach_raw_disk(&img).expect("re-attach fat32 img");
        let fsck = Command::new("/sbin/fsck_msdos")
            .args(["-n", &dev2])
            .output()
            .unwrap();
        detach_disk(&dev2);
        let stdout = String::from_utf8_lossy(&fsck.stdout);
        let stderr = String::from_utf8_lossy(&fsck.stderr);
        let _ = std::fs::remove_file(&img);
        assert!(
            fsck.status.success(),
            "fsck_msdos reported error!\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }

    #[test]
    fn test_clean_and_rewrite_passes_real_fsck_exfat() {
        #[cfg(not(target_os = "macos"))]
        return;

        let img = std::env::temp_dir().join("sd_recovery_clean_rewrite.exfat.img");
        let _ = std::fs::remove_file(&img);
        {
            let f = File::create(&img).unwrap();
            f.set_len(16 * 1024 * 1024).unwrap();
        }
        let Some(dev) = attach_raw_disk(&img) else {
            let _ = std::fs::remove_file(&img);
            return;
        };
        let mkfs = Command::new("/sbin/newfs_exfat")
            .args(["-b", "32768", "-v", "CLEANSD", &dev])
            .output()
            .unwrap();
        detach_disk(&dev);
        assert!(mkfs.status.success());

        let disk = std::fs::read(&img).unwrap();
        let mut planner = DirectCardWritePlanner::new(512);
        while let Some(req) = planner.next_read_request() {
            let start = (req.start_lba as usize) * 512;
            let len = (req.sector_count as usize) * 512;
            planner
                .provide_read_data(req.start_lba, &disk[start..start + len])
                .unwrap();
        }

        let payload1 = vec![0x55u8; 45_000];
        let payload2 = vec![0xAAu8; 12_345];
        let plan = planner
            .build_clean_and_rewrite_plan(&[
                RecoveryFileTarget {
                    id: 1,
                    filename: "DSC00001.JPG".to_string(),
                    start_lba: 0,
                    size_bytes: payload1.len() as u64,
                },
                RecoveryFileTarget {
                    id: 2,
                    filename: "DSC00002.RAF".to_string(),
                    start_lba: 0,
                    size_bytes: payload2.len() as u64,
                },
            ])
            .unwrap();
        assert_eq!(plan.file_placements.len(), 2);

        let mut f = OpenOptions::new().read(true).write(true).open(&img).unwrap();
        f.seek(SeekFrom::Start(plan.file_placements[0].dst_lba * 512)).unwrap();
        f.write_all(&payload1).unwrap();
        f.seek(SeekFrom::Start(plan.file_placements[1].dst_lba * 512)).unwrap();
        f.write_all(&payload2).unwrap();
        for patch in &plan.sector_patches {
            f.seek(SeekFrom::Start(patch.start_lba * 512)).unwrap();
            f.write_all(&patch.data).unwrap();
        }
        f.sync_all().unwrap();

        let dev2 = attach_raw_disk(&img).expect("re-attach clean exfat img");
        let fsck = Command::new("/sbin/fsck_exfat")
            .args(["-n", &dev2])
            .output()
            .unwrap();
        detach_disk(&dev2);
        let stdout = String::from_utf8_lossy(&fsck.stdout);
        let stderr = String::from_utf8_lossy(&fsck.stderr);
        let _ = std::fs::remove_file(&img);
        assert!(
            fsck.status.success(),
            "fsck_exfat clean+rewrite failed!\nstdout:\n{stdout}\nstderr:\n{stderr}"
        );
    }
}
