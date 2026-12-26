pub mod isobmff;
pub mod jpeg;
pub mod raf;
pub mod tiff_raw;

use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CameraBrand {
    Generic,
    Sony,
    Fujifilm,
    Canon,
    Nikon,
    Leica,
    PanasonicLumix,
    OlympusOm,
    AppleOrMobile,
}

impl CameraBrand {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Generic => "Generic",
            Self::Sony => "Sony",
            Self::Fujifilm => "Fujifilm",
            Self::Canon => "Canon",
            Self::Nikon => "Nikon",
            Self::Leica => "Leica",
            Self::PanasonicLumix => "Panasonic Lumix",
            Self::OlympusOm => "Olympus / OM System",
            Self::AppleOrMobile => "HEIF Camera",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageFormat {
    Jpeg,
    Heif,
    SonyArw,
    FujifilmRaf,
    CanonCr3,
    CanonCr2,
    NikonNef,
    LeicaOrUniversalDng,
    PanasonicRw2,
    OlympusOrf,
    MovVideo,
    Mp4Video,
    ThreeGpVideo,
    AviVideo,
    MkvVideo,
    WebmVideo,
    MxfVideo,
    MtsVideo,
}

impl ImageFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Jpeg => "JPG",
            Self::Heif => "HIF",
            Self::SonyArw => "ARW",
            Self::FujifilmRaf => "RAF",
            Self::CanonCr3 => "CR3",
            Self::CanonCr2 => "CR2",
            Self::NikonNef => "NEF",
            Self::LeicaOrUniversalDng => "DNG",
            Self::PanasonicRw2 => "RW2",
            Self::OlympusOrf => "ORF",
            Self::MovVideo => "MOV",
            Self::Mp4Video => "MP4",
            Self::ThreeGpVideo => "3GP",
            Self::AviVideo => "AVI",
            Self::MkvVideo => "MKV",
            Self::WebmVideo => "WEBM",
            Self::MxfVideo => "MXF",
            Self::MtsVideo => "MTS",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG Image (.JPG)",
            Self::Heif => "HEIF / 10-bit HIF (.HEIC/.HIF)",
            Self::SonyArw => "Sony Alpha RAW (.ARW)",
            Self::FujifilmRaf => "Fujifilm RAW (.RAF)",
            Self::CanonCr3 => "Canon RAW v3 (.CR3)",
            Self::CanonCr2 => "Canon RAW v2 (.CR2)",
            Self::NikonNef => "Nikon Electronic Format (.NEF)",
            Self::LeicaOrUniversalDng => "Leica / Digital Negative (.DNG/.RWL)",
            Self::PanasonicRw2 => "Panasonic Lumix RAW (.RW2)",
            Self::OlympusOrf => "Olympus / OM System RAW (.ORF)",
            Self::MovVideo => "QuickTime Camera Video (.MOV)",
            Self::Mp4Video => "MP4 Camera Video (.MP4/.M4V)",
            Self::ThreeGpVideo => "3GPP Mobile Video (.3GP/.3G2)",
            Self::AviVideo => "AVI Video (.AVI)",
            Self::MkvVideo => "Matroska Video (.MKV)",
            Self::WebmVideo => "WebM Video (.WEBM)",
            Self::MxfVideo => "Broadcast MXF Video (.MXF)",
            Self::MtsVideo => "AVCHD Transport Stream (.MTS/.M2TS)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbeddedPreview {
    /// Offset relative to the start of the carved file.
    pub relative_offset: u64,
    pub length: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CarvedCandidate {
    pub format: ImageFormat,
    pub brand: CameraBrand,
    pub camera_model: Option<String>,
    /// Exact or structural-minimum byte length determined from container headers/markers.
    pub estimated_size_bytes: Option<u64>,
    pub embedded_preview: Option<EmbeddedPreview>,
}

/// Captured 64KB diagnostic fingerprint when an unsupported camera/media format is encountered.
/// Guarantees zero data mutation on the SD card while providing everything needed to add a parser plugin later.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FormatFingerprint {
    pub lba: u64,
    pub byte_offset: u64,
    pub magic_hex_32b: String,
    pub extension_hint: Option<String>,
    pub camera_make_hint: Option<String>,
    pub container_family: String,
    pub reason: String,
    #[serde(skip)]
    pub header_sample_64kb: Vec<u8>,
}

impl FormatFingerprint {
    pub fn from_window(
        window: &[u8],
        lba: u64,
        sector_size: u32,
        extension_hint: Option<String>,
        camera_make_hint: Option<String>,
        container_family: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        let sample_len = window.len().min(64 * 1024);
        let magic_len = window.len().min(32);
        let magic_hex_32b = window[..magic_len]
            .iter()
            .map(|b| format!("{b:02X}"))
            .collect::<Vec<_>>()
            .join(" ");

        Self {
            lba,
            byte_offset: lba * u64::from(sector_size),
            magic_hex_32b,
            extension_hint,
            camera_make_hint,
            container_family: container_family.into(),
            reason: reason.into(),
            header_sample_64kb: window[..sample_len].to_vec(),
        }
    }

    /// Saves `<prefix>.json` and `<prefix>.header64k.bin` to host storage for future format development.
    pub fn save_to_dir(&self, dir: &Path) -> io::Result<(PathBuf, PathBuf)> {
        fs::create_dir_all(dir)?;
        let stem = format!("unsupported_lba_{}", self.lba);
        let json_path = dir.join(format!("{stem}.json"));
        let bin_path = dir.join(format!("{stem}.header64k.bin"));
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
        fs::write(&json_path, json)?;
        fs::write(&bin_path, &self.header_sample_64kb)?;
        Ok((json_path, bin_path))
    }
}

#[derive(Debug, Clone)]
pub enum ProbeOutcome {
    NotAHeader,
    Supported(CarvedCandidate),
    UnsupportedFormat(FormatFingerprint),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtensionClassification {
    SupportedImage(ImageFormat),
    /// Camera system index/sidecar files (.CTG, .DAT, .BIN, .THM, .XML, .SAV) — safe to ignore.
    IgnorableSystemFile,
    /// Unrecognized or not-yet-implemented camera/RAW/video format — triggers Fail-Safe Stop!
    UnsupportedMediaFormat(String),
}

pub fn classify_dcim_extension(ext_upper: &str) -> ExtensionClassification {
    match ext_upper {
        "JPG" | "JPEG" => ExtensionClassification::SupportedImage(ImageFormat::Jpeg),
        "HIF" | "HEIC" | "HEIF" => ExtensionClassification::SupportedImage(ImageFormat::Heif),
        "ARW" | "SR2" | "SRF" => ExtensionClassification::SupportedImage(ImageFormat::SonyArw),
        "RAF" => ExtensionClassification::SupportedImage(ImageFormat::FujifilmRaf),
        "CR3" => ExtensionClassification::SupportedImage(ImageFormat::CanonCr3),
        "CR2" => ExtensionClassification::SupportedImage(ImageFormat::CanonCr2),
        "NEF" | "NRW" => ExtensionClassification::SupportedImage(ImageFormat::NikonNef),
        "DNG" | "RWL" => ExtensionClassification::SupportedImage(ImageFormat::LeicaOrUniversalDng),
        "RW2" => ExtensionClassification::SupportedImage(ImageFormat::PanasonicRw2),
        "ORF" | "ORI" => ExtensionClassification::SupportedImage(ImageFormat::OlympusOrf),
        "MOV" | "QT" => ExtensionClassification::SupportedImage(ImageFormat::MovVideo),
        "MP4" | "M4V" | "F4V" | "CRM" => {
            ExtensionClassification::SupportedImage(ImageFormat::Mp4Video)
        }
        "3GP" | "3G2" => ExtensionClassification::SupportedImage(ImageFormat::ThreeGpVideo),
        "AVI" => ExtensionClassification::SupportedImage(ImageFormat::AviVideo),
        "MKV" => ExtensionClassification::SupportedImage(ImageFormat::MkvVideo),
        "WEBM" => ExtensionClassification::SupportedImage(ImageFormat::WebmVideo),
        "MXF" => ExtensionClassification::SupportedImage(ImageFormat::MxfVideo),
        "MTS" | "M2TS" | "TS" | "MPG" | "MPEG" => {
            ExtensionClassification::SupportedImage(ImageFormat::MtsVideo)
        }
        ""
        | "CTG"
        | "DAT"
        | "BIN"
        | "XML"
        | "THM"
        | "LRV"
        | "IND"
        | "INP"
        | "INT"
        | "BNP"
        | "BDM"
        | "MPL"
        | "CPI"
        | "PPN"
        | "BIM"
        | "DB"
        | "TXT"
        | "LOG"
        | "SAV"
        | "CFG"
        | "LUT"
        | "XMP"
        | "DSC" => ExtensionClassification::IgnorableSystemFile,
        other => ExtensionClassification::UnsupportedMediaFormat(other.to_string()),
    }
}

/// Unified header probe at a sector boundary.
pub fn probe_sector_header(window: &[u8], lba: u64, sector_size: u32) -> ProbeOutcome {
    if window.len() < 16 {
        return ProbeOutcome::NotAHeader;
    }

    // 1. Fujifilm RAF ("FUJIFILMCCD-RAW ")
    if window.starts_with(b"FUJIFILMCCD-RAW ") {
        return raf::probe_raf(window, lba, sector_size);
    }

    // 2. JPEG ("FF D8 FF" + valid 4th marker byte E0..FE or DB/C0/C4)
    if window[0] == 0xFF
        && window[1] == 0xD8
        && window[2] == 0xFF
        && matches!(window[3], 0xC0..=0xFE)
    {
        return jpeg::probe_jpeg(window);
    }

    // 3. ISOBMFF family (`....ftyp` at bytes 4..8): Canon CR3, HEIF/HIF, MOV, MP4, 3GP, etc.
    if &window[4..8] == b"ftyp" {
        return isobmff::probe_isobmff(window, lba, sector_size);
    }

    // 3b. RIFF AVI video (`RIFF` + u32_le size + `AVI `)
    if window.len() >= 12 && &window[0..4] == b"RIFF" && &window[8..12] == b"AVI " {
        let riff_size = u32::from_le_bytes([window[4], window[5], window[6], window[7]]) as u64;
        if riff_size >= 64 {
            return ProbeOutcome::Supported(CarvedCandidate {
                format: ImageFormat::AviVideo,
                brand: CameraBrand::Generic,
                camera_model: None,
                estimated_size_bytes: Some(riff_size.saturating_add(8)),
                embedded_preview: None,
            });
        }
    }

    // 3c. Matroska / WebM EBML header (`1A 45 DF A3`)
    if window.len() >= 32 && &window[0..4] == &[0x1A, 0x45, 0xDF, 0xA3] {
        let is_webm = window[..window.len().min(64)]
            .windows(4)
            .any(|w| w == b"webm");
        let is_mkv = window[..window.len().min(64)]
            .windows(8)
            .any(|w| w == b"matroska");
        if is_webm || is_mkv {
            return ProbeOutcome::Supported(CarvedCandidate {
                format: if is_webm {
                    ImageFormat::WebmVideo
                } else {
                    ImageFormat::MkvVideo
                },
                brand: CameraBrand::Generic,
                camera_model: None,
                estimated_size_bytes: None,
                embedded_preview: None,
            });
        }
    }

    // 3d. Broadcast / Cinema MXF header (SMPTE KLV Partition Pack UL prefix)
    if window.len() >= 14
        && window[0..14]
            == [
                0x06, 0x0E, 0x2B, 0x34, 0x02, 0x05, 0x01, 0x01, 0x0D, 0x01, 0x02, 0x01, 0x01, 0x02,
            ]
    {
        return ProbeOutcome::Supported(CarvedCandidate {
            format: ImageFormat::MxfVideo,
            brand: CameraBrand::Generic,
            camera_model: None,
            estimated_size_bytes: None,
            embedded_preview: None,
        });
    }

    // 4. TIFF & Custom-TIFF RAW family:
    //    - Standard Little-Endian TIFF: 49 49 2A 00 (Sony ARW, Nikon NEF, Canon CR2, Leica/Adobe DNG, etc.)
    //    - Standard Big-Endian TIFF:    4D 4D 00 2A (Nikon NEF, Leica DNG, Hasselblad/PhaseOne)
    //    - Panasonic Lumix RW2 / Leica: 49 49 55 00
    //    - Olympus / OM System ORF:     49 49 52 4F ("IIRO") or 49 49 52 53 ("IIRS")
    let is_tiff_family = matches!(
        &window[0..4],
        [0x49, 0x49, 0x2A, 0x00]
            | [0x4D, 0x4D, 0x00, 0x2A]
            | [0x49, 0x49, 0x55, 0x00]
            | [0x49, 0x49, 0x52, 0x4F]
            | [0x49, 0x49, 0x52, 0x53]
    );
    if is_tiff_family {
        return tiff_raw::probe_tiff_raw(window, lba, sector_size);
    }

    // 5. Known exotic camera RAW signatures not yet supported -> Fail-Safe Immediate Stop!
    //    - Sigma / Foveon X3F: "FOVb"
    //    - Phase One IIQ: "IIII" header at offset 8 ("II*\0" + "IIII") handled in tiff_raw, or standalone
    //    - Canon old CRW (CIFF): bytes 6..14 == "HEAPCCDR"
    //    - Minolta MRW: "\x00MRM"
    if window.starts_with(b"FOVb") {
        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
            window,
            lba,
            sector_size,
            Some("X3F".to_string()),
            Some("Sigma".to_string()),
            "Sigma Foveon X3F",
            "Detected Sigma RAW (.X3F - FOVb) signature without safe EOF parser.",
        ));
    }
    if window.len() >= 14 && &window[6..14] == b"HEAPCCDR" {
        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
            window,
            lba,
            sector_size,
            Some("CRW".to_string()),
            Some("Canon".to_string()),
            "Canon CIFF (.CRW)",
            "Detected legacy Canon CIFF (.CRW) format without active parser.",
        ));
    }
    if window.starts_with(b"\x00MRM") {
        return ProbeOutcome::UnsupportedFormat(FormatFingerprint::from_window(
            window,
            lba,
            sector_size,
            Some("MRW".to_string()),
            Some("Minolta".to_string()),
            "Minolta RAW (.MRW)",
            "Detected Minolta RAW (.MRW) signature — not yet supported.",
        ));
    }

    ProbeOutcome::NotAHeader
}
