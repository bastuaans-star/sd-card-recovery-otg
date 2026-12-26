mod synth_img;

use recovery_engine::{
    inspect_boot_sectors, FailSafePolicy, ImageFileBlockSource, ReadOnlyBlockSource, ScanConfig,
    StepStatus, StreamingRecoveryScanner,
};
use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return ExitCode::from(1);
    }

    match args[0].as_str() {
        "gen-test-img" => {
            let mut out = PathBuf::from("testdata/sample_sd.img");
            let mut size_mb = 16usize;
            let mut inject_unsupported = false;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--output" if i + 1 < args.len() => {
                        out = PathBuf::from(&args[i + 1]);
                        i += 2;
                    }
                    "--size-mb" if i + 1 < args.len() => {
                        size_mb = args[i + 1].parse().unwrap_or(16);
                        i += 2;
                    }
                    "--inject-unsupported" => {
                        inject_unsupported = true;
                        i += 1;
                    }
                    _ => i += 1,
                }
            }
            if let Err(e) =
                synth_img::generate_quick_formatted_sd_image(&out, size_mb, inject_unsupported)
            {
                eprintln!("Failed to generate image: {e}");
                return ExitCode::from(2);
            }
            println!(
                "Generated synthetic Quick-Formatted exFAT image at {} ({} MB, inject_unsupported={})",
                out.display(),
                size_mb,
                inject_unsupported
            );
            ExitCode::SUCCESS
        }
        "inspect" => {
            if args.len() < 2 {
                print_usage();
                return ExitCode::from(1);
            }
            let src = match ImageFileBlockSource::open_read_only(&args[1], 512) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Error opening image read-only: {e}");
                    return ExitCode::from(2);
                }
            };
            let sectors_to_read = 1000u64.min(src.total_sectors()) as usize;
            let mut buf = vec![0u8; sectors_to_read * 512];
            if let Err(e) = src.read_sectors(0, &mut buf) {
                eprintln!("Read error: {e}");
                return ExitCode::from(2);
            }
            let report = inspect_boot_sectors(&buf, 512);
            println!("=== BOOT & 1000-SECTOR INSPECTION REPORT ===");
            println!("Partition Scheme : {}", report.partition_scheme);
            println!("Filesystem       : {}", report.filesystem_type);
            println!("Partition LBA    : {}", report.partition_start_lba);
            println!("Volume Sectors   : {}", report.volume_total_sectors);
            println!("Cluster Heap LBA : {:?}", report.cluster_heap_start_lba);
            println!("Cluster Size     : {:?} bytes", report.bytes_per_cluster);
            println!(
                "Entropy Check    : {:.3} bits/byte (0x00={:.1}%, 0xFF={:.1}%)",
                report.entropy_check.shannon_entropy,
                report.entropy_check.zero_byte_ratio * 100.0,
                report.entropy_check.ff_byte_ratio * 100.0
            );
            println!("Advisory         : {}", report.entropy_check.advisory_message);
            println!("\n--- Sector 0 (MBR) Hex Preview ---\n{}", report.hex_preview_sector0);
            if let Some(vbr_hex) = report.hex_preview_vbr {
                println!("--- Partition VBR Hex Preview ---\n{vbr_hex}");
            }
            ExitCode::SUCCESS
        }
        "scan" => {
            if args.len() < 2 {
                print_usage();
                return ExitCode::from(1);
            }
            let img_path = &args[1];
            let mut out_dir = PathBuf::from("testdata/out/default");
            let mut i = 2;
            while i < args.len() {
                if args[i] == "--out-dir" && i + 1 < args.len() {
                    out_dir = PathBuf::from(&args[i + 1]);
                    i += 2;
                } else {
                    i += 1;
                }
            }

            let src = match ImageFileBlockSource::open_read_only(img_path, 512) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Error opening image read-only: {e}");
                    return ExitCode::from(2);
                }
            };

            let cfg = ScanConfig {
                sector_size: 512,
                total_sectors: src.total_sectors(),
                fail_safe_policy: FailSafePolicy::StopImmediately,
                thumb_output_dir: Some(out_dir.join("thumbs")),
                diagnostic_output_dir: Some(out_dir.join("diagnostics")),
            };

            let mut scanner = StreamingRecoveryScanner::new(cfg);
            let chunk_sectors = 256u64; // 128 KB USB BOT transfer simulation
            let mut chunk_buf = vec![0u8; (chunk_sectors as usize) * 512];
            let mut lba = 0u64;

            while lba < src.total_sectors() {
                let rem_sectors = (src.total_sectors() - lba).min(chunk_sectors) as usize;
                let slice = &mut chunk_buf[..rem_sectors * 512];
                src.read_sectors(lba, slice).expect("read_sectors failed");

                match scanner.feed_sectors(lba, slice).expect("feed_sectors failed") {
                    StepStatus::Continue { .. } => {}
                    StepStatus::HaltedUnsupported {
                        fingerprint,
                        saved_json_path,
                        saved_bin_path,
                    } => {
                        println!("!!! [FAIL-SAFE IMMEDIATE STOP TRIGGERED] !!!");
                        println!("LBA            : {}", fingerprint.lba);
                        println!("Container      : {}", fingerprint.container_family);
                        println!("Reason         : {}", fingerprint.reason);
                        println!("Magic (32B)    : {}", fingerprint.magic_hex_32b);
                        println!("Saved JSON     : {:?}", saved_json_path);
                        println!("Saved 64KB Bin : {:?}", saved_bin_path);
                        return ExitCode::from(10);
                    }
                }
                lba += rem_sectors as u64;
            }

            if let StepStatus::HaltedUnsupported {
                fingerprint,
                saved_json_path,
                saved_bin_path,
            } = scanner.finish().expect("finish failed")
            {
                println!("!!! [FAIL-SAFE IMMEDIATE STOP AT FLUSH] !!!");
                println!("LBA: {}, Reason: {}", fingerprint.lba, fingerprint.reason);
                println!("Saved JSON: {:?}, Bin: {:?}", saved_json_path, saved_bin_path);
                return ExitCode::from(10);
            }

            println!(
                "=== SCAN COMPLETED: Found {} recoverable camera files ===",
                scanner.discovered_files().len()
            );
            for item in scanner.discovered_files() {
                println!(
                    "  #{:02} | {:<4} | {:<19} | Model={:<10} | File={:<14} | LBA={:<5} | Size={:<6} B | Thumb={}",
                    item.id,
                    item.format.extension(),
                    item.brand.as_str(),
                    item.camera_model.as_deref().unwrap_or("-"),
                    item.original_filename.as_deref().unwrap_or("(carved)"),
                    item.start_lba,
                    item.size_bytes.unwrap_or(0),
                    item.thumbnail_path.as_deref().unwrap_or("none")
                );
            }
            ExitCode::SUCCESS
        }
        _ => {
            print_usage();
            ExitCode::from(1)
        }
    }
}

fn print_usage() {
    eprintln!(
        "Usage:
  recovery-cli gen-test-img --output <path.img> [--size-mb 16] [--inject-unsupported]
  recovery-cli inspect <path.img>
  recovery-cli scan <path.img> [--out-dir <dir>]"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use recovery_engine::ImageFormat;
    use std::fs;

    #[test]
    fn test_all_9_camera_brands_and_formats_recovered_with_thumbnails() {
        let tmp_dir = std::env::temp_dir().join("sd_recovery_test_supported");
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let img_path = tmp_dir.join("supported.img");

        synth_img::generate_quick_formatted_sd_image(&img_path, 8, false).unwrap();

        let src = ImageFileBlockSource::open_read_only(&img_path, 512).unwrap();
        let cfg = ScanConfig {
            sector_size: 512,
            total_sectors: src.total_sectors(),
            fail_safe_policy: FailSafePolicy::StopImmediately,
            thumb_output_dir: Some(tmp_dir.join("thumbs")),
            diagnostic_output_dir: Some(tmp_dir.join("diag")),
        };

        let mut scanner = StreamingRecoveryScanner::new(cfg);
        let mut buf = vec![0u8; 128 * 1024]; // 128 KB streaming blocks
        let mut lba = 0u64;
        while lba < src.total_sectors() {
            let rem = (src.total_sectors() - lba).min(256) as usize;
            src.read_sectors(lba, &mut buf[..rem * 512]).unwrap();
            let status = scanner.feed_sectors(lba, &buf[..rem * 512]).unwrap();
            assert!(matches!(status, StepStatus::Continue { .. }));
            lba += rem as u64;
        }
        scanner.finish().unwrap();

        let found = scanner.discovered_files();
        assert_eq!(found.len(), 9, "Expected all 9 camera formats to be recovered");

        let formats: Vec<ImageFormat> = found.iter().map(|f| f.format).collect();
        assert_eq!(
            formats,
            vec![
                ImageFormat::Jpeg,
                ImageFormat::Heif,
                ImageFormat::SonyArw,
                ImageFormat::FujifilmRaf,
                ImageFormat::CanonCr3,
                ImageFormat::NikonNef,
                ImageFormat::LeicaOrUniversalDng,
                ImageFormat::PanasonicRw2,
                ImageFormat::OlympusOrf,
            ]
        );

        // Verify original filenames were recovered from surviving DCIM orphan directory cluster!
        assert_eq!(found[0].original_filename.as_deref(), Some("DSC00101.JPG"));
        assert_eq!(found[2].original_filename.as_deref(), Some("DSC00103.ARW"));
        assert_eq!(found[3].original_filename.as_deref(), Some("DSCF0204.RAF"));
        assert_eq!(found[4].original_filename.as_deref(), Some("IMG_0305.CR3"));
        assert_eq!(found[5].original_filename.as_deref(), Some("DSC_0406.NEF"));
        assert_eq!(found[6].original_filename.as_deref(), Some("L1000507.DNG"));
        assert_eq!(found[7].original_filename.as_deref(), Some("P1010608.RW2"));
        assert_eq!(found[8].original_filename.as_deref(), Some("OM100709.ORF"));

        // Verify embedded thumbnails were extracted to disk for formats with JPEG previews
        for idx in [0, 2, 3, 4, 5, 6, 7, 8] {
            let thumb_path = found[idx]
                .thumbnail_path
                .as_ref()
                .expect("expected extracted thumbnail");
            let thumb_bytes = fs::read(thumb_path).unwrap();
            assert_eq!(&thumb_bytes[0..2], &[0xFF, 0xD8]);
            assert_eq!(&thumb_bytes[thumb_bytes.len() - 2..], &[0xFF, 0xD9]);
        }

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn test_fail_safe_stops_immediately_on_unsupported_format_and_dumps_64kb_header() {
        let tmp_dir = std::env::temp_dir().join("sd_recovery_test_unsupported");
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let img_path = tmp_dir.join("unsupported.img");

        synth_img::generate_quick_formatted_sd_image(&img_path, 8, true).unwrap();
        let original_img_bytes = fs::read(&img_path).unwrap();

        let src = ImageFileBlockSource::open_read_only(&img_path, 512).unwrap();
        let cfg = ScanConfig {
            sector_size: 512,
            total_sectors: src.total_sectors(),
            fail_safe_policy: FailSafePolicy::StopImmediately,
            thumb_output_dir: Some(tmp_dir.join("thumbs")),
            diagnostic_output_dir: Some(tmp_dir.join("diag")),
        };

        let mut scanner = StreamingRecoveryScanner::new(cfg);
        let mut buf = vec![0u8; 128 * 1024];
        let mut lba = 0u64;
        let mut halted = false;

        while lba < src.total_sectors() {
            let rem = (src.total_sectors() - lba).min(256) as usize;
            src.read_sectors(lba, &mut buf[..rem * 512]).unwrap();
            match scanner.feed_sectors(lba, &buf[..rem * 512]).unwrap() {
                StepStatus::Continue { .. } => {}
                StepStatus::HaltedUnsupported {
                    fingerprint,
                    saved_json_path,
                    saved_bin_path,
                } => {
                    halted = true;
                    assert_eq!(fingerprint.extension_hint.as_deref(), Some("X3F"));
                    let json_p = saved_json_path.expect("json fingerprint path");
                    let bin_p = saved_bin_path.expect("64KB bin fingerprint path");
                    assert!(PathBuf::from(&json_p).exists());
                    let sample = fs::read(&bin_p).unwrap();
                    assert_eq!(&sample[0..4], b"FOVb");
                    assert_eq!(sample.len(), 64 * 1024);
                    break;
                }
            }
            lba += rem as u64;
        }

        assert!(halted, "Scanner must halt immediately when hitting unsupported .X3F");
        // Guarantee 100% zero mutation on source disk image!
        let after_img_bytes = fs::read(&img_path).unwrap();
        assert_eq!(original_img_bytes, after_img_bytes);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
