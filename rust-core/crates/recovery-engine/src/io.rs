use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Invalid sector alignment: buffer len {0} is not a multiple of sector size {1}")]
    UnalignedBuffer(usize, u32),
    #[error("Out of bounds read at LBA {lba} (total sectors: {total})")]
    OutOfBounds { lba: u64, total: u64 },
    #[error("Scanner already halted due to fail-safe policy")]
    AlreadyHalted,
}

/// Strictly Read-Only block device abstraction.
/// Intentionally omits any write/erase/trim methods so upper layers can never mutate storage.
pub trait ReadOnlyBlockSource {
    fn sector_size(&self) -> u32;
    fn total_sectors(&self) -> u64;
    fn read_sectors(&self, start_lba: u64, buf: &mut [u8]) -> Result<usize, EngineError>;
}

/// Read-only `.img` file block reader for deterministic testing on desktop/CI.
pub struct ImageFileBlockSource {
    file: File,
    sector_size: u32,
    total_sectors: u64,
}

impl ImageFileBlockSource {
    pub fn open_read_only(path: impl AsRef<Path>, sector_size: u32) -> Result<Self, EngineError> {
        // File::open opens strictly in O_RDONLY mode.
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let total_sectors = len / u64::from(sector_size);
        Ok(Self {
            file,
            sector_size,
            total_sectors,
        })
    }
}

impl ReadOnlyBlockSource for ImageFileBlockSource {
    fn sector_size(&self) -> u32 {
        self.sector_size
    }

    fn total_sectors(&self) -> u64 {
        self.total_sectors
    }

    fn read_sectors(&self, start_lba: u64, buf: &mut [u8]) -> Result<usize, EngineError> {
        if buf.len() % (self.sector_size as usize) != 0 {
            return Err(EngineError::UnalignedBuffer(buf.len(), self.sector_size));
        }
        if start_lba >= self.total_sectors {
            return Err(EngineError::OutOfBounds {
                lba: start_lba,
                total: self.total_sectors,
            });
        }
        let byte_offset = start_lba * u64::from(self.sector_size);
        let max_bytes =
            ((self.total_sectors - start_lba) * u64::from(self.sector_size)) as usize;
        let to_read = buf.len().min(max_bytes);
        self.file.read_exact_at(&mut buf[..to_read], byte_offset)?;
        Ok(to_read)
    }
}

/// Formats raw bytes into a classic 16-byte-per-row Hex + ASCII dump for Phase 1 OTG inspection.
pub fn format_hex_dump(data: &[u8], base_offset: u64, max_bytes: usize) -> String {
    let slice = &data[..data.len().min(max_bytes)];
    let mut out = String::with_capacity((slice.len() / 16 + 1) * 76);
    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        let addr = base_offset + (row_idx * 16) as u64;
        out.push_str(&format!("{addr:08X}  "));
        for i in 0..16 {
            if i < chunk.len() {
                out.push_str(&format!("{:02X} ", chunk[i]));
            } else {
                out.push_str("   ");
            }
            if i == 7 {
                out.push(' ');
            }
        }
        out.push_str(" |");
        for &b in chunk {
            if (0x20..=0x7E).contains(&b) {
                out.push(b as char);
            } else {
                out.push('.');
            }
        }
        out.push_str("|\n");
    }
    out
}
