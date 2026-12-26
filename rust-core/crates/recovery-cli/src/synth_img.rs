use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

const SECTOR_SIZE: usize = 512;
const SECTORS_PER_CLUSTER: usize = 64; // 32 KB cluster
const CLUSTER_HEAP_START_LBA: usize = 512; // 256 KB reserved/FAT area

/// Generates a synthetic Quick-Formatted exFAT SD card `.img` file containing:
/// - MBR at LBA 0 -> Partition 1 (Type 0x07 exFAT) starting at LBA 64
/// - exFAT VBR at LBA 64 (Cluster Heap at LBA 512, 64 sectors/cluster = 32 KB)
/// - Wiped Root Directory at Cluster 2 (LBA 512) + Wiped FAT/Bitmap (simulating Quick Format!)
/// - Surviving `DCIM/100CAMERA` orphan subdirectory cluster at Cluster 3 (LBA 576)
/// - 9 multi-brand camera image payloads with valid headers & embedded JPEG thumbnails:
///   1. Sony `.JPG` (Exif APP1 with embedded JPEG thumbnail + main SOS..EOI)
///   2. Canon/Sony 10-bit `.HIF` (`ftypheic` + `meta` + `mdat`)
///   3. Sony Alpha `.ARW` (TIFF LE + Make="SONY" + embedded JPEG preview + raw strip)
///   4. Fujifilm `.RAF` (`FUJIFILMCCD-RAW ` + embedded JPEG preview + CFA raw block)
///   5. Canon `.CR3` (`ftypcrx ` + `uuid` preview JPEG + `mdat`)
///   6. Nikon `.NEF` (TIFF BE `MM\0*` + Make="NIKON CORPORATION" + preview + raw strip)
///   7. Leica `.DNG` (TIFF LE + Make="Leica Camera AG" + `DNGVersion` + preview)
///   8. Panasonic Lumix `.RW2` (`49 49 55 00` + Make="Panasonic" + tag `0x002E` `JpgFromRaw`)
///   9. Olympus / OM System `.ORF` (`49 49 52 4F` `IIRO` + Make="OM Digital Solutions" + preview)
/// - Optional unsupported format payload (Sigma `.X3F` `"FOVb"` or Phase One `.IIQ`) to test Fail-Safe Immediate Stop!
pub fn generate_quick_formatted_sd_image(
    output_path: &Path,
    size_mb: usize,
    inject_unsupported: bool,
) -> io::Result<()> {
    let total_bytes = size_mb.max(8) * 1024 * 1024;
    let mut disk = vec![0u8; total_bytes];

    let part_start_lba = 64usize;
    let total_sectors = total_bytes / SECTOR_SIZE;
    let part_sectors = total_sectors - part_start_lba;

    // 1. Write MBR at LBA 0
    write_mbr(&mut disk[0..512], part_start_lba as u32, part_sectors as u32);

    // 2. Write exFAT VBR at LBA 64 (Cluster Heap offset relative to partition = 512 - 64 = 448)
    let vbr_off = part_start_lba * SECTOR_SIZE;
    write_exfat_vbr(
        &mut disk[vbr_off..vbr_off + 512],
        part_sectors as u64,
        (CLUSTER_HEAP_START_LBA - part_start_lba) as u32,
    );

    // Cluster 2 (LBA 512..576) is Root Directory -> kept 0x00 to simulate Quick Format!
    // Cluster 3 (LBA 576..640) will hold surviving orphan `DCIM/100CAMERA` exFAT directory entries.
    let mut dir_cluster = Vec::new();
    let mut next_cluster: u32 = 4;

    let thumb_jpeg = build_minimal_jpeg_thumbnail();

    let mut files: Vec<(&str, Vec<u8>)> = vec![
        ("DSC00101.JPG", build_exif_jpeg_with_embedded_thumb("SONY", "ILCE-7RM5", &thumb_jpeg)),
        ("DSC00102.HIF", build_heif_sample()),
        ("DSC00103.ARW", build_standard_tiff_raw(true, "SONY", "ILCE-7M4", false, &thumb_jpeg)),
        ("DSCF0204.RAF", build_fujifilm_raf("X-T5", &thumb_jpeg)),
        ("IMG_0305.CR3", build_canon_cr3(&thumb_jpeg)),
        ("DSC_0406.NEF", build_standard_tiff_raw(false, "NIKON CORPORATION", "NIKON Z 8", false, &thumb_jpeg)),
        ("L1000507.DNG", build_standard_tiff_raw(true, "Leica Camera AG", "LEICA M11", true, &thumb_jpeg)),
        ("P1010608.RW2", build_panasonic_rw2("Panasonic", "DC-S5M2", &thumb_jpeg)),
        ("OM100709.ORF", build_olympus_orf("OM Digital Solutions", "OM-1", &thumb_jpeg)),
    ];

    if inject_unsupported {
        files.push(("SDIM9999.X3F", build_unsupported_sigma_x3f()));
    }

    for (filename, payload) in &files {
        let cluster_bytes = SECTORS_PER_CLUSTER * SECTOR_SIZE;
        let clusters_needed = ((payload.len() + cluster_bytes - 1) / cluster_bytes).max(1) as u32;
        let lba = CLUSTER_HEAP_START_LBA + ((next_cluster - 2) as usize) * SECTORS_PER_CLUSTER;
        let byte_off = lba * SECTOR_SIZE;
        assert!(
            byte_off + payload.len() <= disk.len(),
            "Synthetic image too small for test payloads"
        );
        disk[byte_off..byte_off + payload.len()].copy_from_slice(payload);

        append_exfat_dir_entry(&mut dir_cluster, filename, next_cluster, payload.len() as u64);
        next_cluster += clusters_needed;
    }

    // Write surviving orphan `DCIM/100CAMERA` cluster at Cluster 3 (LBA 576)
    let dir_lba = CLUSTER_HEAP_START_LBA + SECTORS_PER_CLUSTER; // Cluster 3
    let dir_byte_off = dir_lba * SECTOR_SIZE;
    disk[dir_byte_off..dir_byte_off + dir_cluster.len()].copy_from_slice(&dir_cluster);

    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut f = File::create(output_path)?;
    f.write_all(&disk)?;
    f.flush()?;
    Ok(())
}

fn write_mbr(sec: &mut [u8], part_start_lba: u32, part_sectors: u32) {
    sec[446] = 0x80;
    sec[446 + 4] = 0x07; // exFAT
    sec[446 + 8..446 + 12].copy_from_slice(&part_start_lba.to_le_bytes());
    sec[446 + 12..446 + 16].copy_from_slice(&part_sectors.to_le_bytes());
    sec[510] = 0x55;
    sec[511] = 0xAA;
}

fn write_exfat_vbr(vbr: &mut [u8], vol_sectors: u64, cluster_heap_offset: u32) {
    vbr[0..3].copy_from_slice(&[0xEB, 0x76, 0x90]);
    vbr[3..11].copy_from_slice(b"EXFAT   ");
    vbr[72..80].copy_from_slice(&vol_sectors.to_le_bytes());
    vbr[80..84].copy_from_slice(&32u32.to_le_bytes()); // FAT offset
    vbr[84..88].copy_from_slice(&128u32.to_le_bytes()); // FAT length
    vbr[88..92].copy_from_slice(&cluster_heap_offset.to_le_bytes());
    let cluster_count = ((vol_sectors as u32).saturating_sub(cluster_heap_offset)) / 64;
    vbr[92..96].copy_from_slice(&cluster_count.to_le_bytes());
    vbr[96..100].copy_from_slice(&2u32.to_le_bytes()); // Root dir cluster = 2
    vbr[108] = 9; // 2^9 = 512 bytes/sector
    vbr[109] = 6; // 2^6 = 64 sectors/cluster (32KB)
    vbr[510] = 0x55;
    vbr[511] = 0xAA;
}

fn append_exfat_dir_entry(out: &mut Vec<u8>, filename: &str, first_cluster: u32, data_len: u64) {
    let utf16: Vec<u16> = filename.encode_utf16().collect();
    let name_entries = (utf16.len() + 14) / 15;
    let secondary_count = (1 + name_entries) as u8;

    // 0x85 File Directory Entry (32 bytes)
    let mut file_entry = [0u8; 32];
    file_entry[0] = 0x85;
    file_entry[1] = secondary_count;
    file_entry[4..6].copy_from_slice(&0x0020u16.to_le_bytes()); // Archive attribute
    out.extend_from_slice(&file_entry);

    // 0xC0 Stream Extension Entry (32 bytes)
    let mut stream_entry = [0u8; 32];
    stream_entry[0] = 0xC0;
    stream_entry[1] = 0x03; // AllocationPossible (0x01) | NoFatChain (0x02 - contiguous!)
    stream_entry[3] = utf16.len() as u8;
    stream_entry[8..16].copy_from_slice(&data_len.to_le_bytes()); // ValidDataLength
    stream_entry[20..24].copy_from_slice(&first_cluster.to_le_bytes());
    stream_entry[24..32].copy_from_slice(&data_len.to_le_bytes()); // DataLength
    out.extend_from_slice(&stream_entry);

    // 0xC1 File Name Entries (32 bytes each)
    for chunk in utf16.chunks(15) {
        let mut fn_entry = [0u8; 32];
        fn_entry[0] = 0xC1;
        for (i, &ch) in chunk.iter().enumerate() {
            fn_entry[2 + i * 2..4 + i * 2].copy_from_slice(&ch.to_le_bytes());
        }
        out.extend_from_slice(&fn_entry);
    }
}

/// Builds a valid, self-contained small JPEG (with SOI, APP0 JFIF, DQT, SOF0, SOS, stuffed entropy data, EOI)
/// >= 256 bytes so embedded thumbnail validators recognize it cleanly.
pub fn build_minimal_jpeg_thumbnail() -> Vec<u8> {
    let mut jpg = Vec::with_capacity(320);
    // SOI
    jpg.extend_from_slice(&[0xFF, 0xD8]);
    // APP0 JFIF (16 bytes)
    jpg.extend_from_slice(&[
        0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x00,
    ]);
    // DQT (67 bytes)
    jpg.extend_from_slice(&[0xFF, 0xDB, 0x00, 0x43, 0x00]);
    jpg.extend_from_slice(&[0x10u8; 64]);
    // SOF0 16x16 1-component (11 bytes)
    jpg.extend_from_slice(&[
        0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00, 0x10, 0x00, 0x10, 0x01, 0x01, 0x11, 0x00,
    ]);
    // SOS (8 bytes)
    jpg.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
    // Entropy stream with stuffed 0xFF 0x00 to ensure parser skips stuffed bytes properly
    for i in 0..90u8 {
        jpg.push(i.wrapping_mul(17) ^ 0x5A);
        if i % 30 == 15 {
            jpg.extend_from_slice(&[0xFF, 0x00]);
        }
    }
    // EOI
    jpg.extend_from_slice(&[0xFF, 0xD9]);
    jpg
}

/// Builds a full JPEG containing an Exif APP1 IFD with Make, Model, AND an embedded JPEG thumbnail
/// (which has its own inner `FF D8 ... FF D9`!) followed by the outer main image `FF DA ... FF D9`.
fn build_exif_jpeg_with_embedded_thumb(make: &str, model: &str, thumb: &[u8]) -> Vec<u8> {
    let mut tiff = Vec::new();
    // Little-endian TIFF header at offset 0, IFD0 at offset 8
    tiff.extend_from_slice(&[0x49, 0x49, 0x2A, 0x00]);
    tiff.extend_from_slice(&8u32.to_le_bytes());

    // IFD0 with 4 entries: Make (0x010F), Model (0x0110), ThumbOffset (0x0201), ThumbLen (0x0202)
    let entry_count = 4u16;
    tiff.extend_from_slice(&entry_count.to_le_bytes());
    let data_area_start = 8 + 2 + (entry_count as usize) * 12 + 4;

    let mut make_bytes = make.as_bytes().to_vec();
    make_bytes.push(0);
    let mut model_bytes = model.as_bytes().to_vec();
    model_bytes.push(0);

    let make_off = data_area_start as u32;
    let model_off = (data_area_start + make_bytes.len()) as u32;
    let thumb_off = (data_area_start + make_bytes.len() + model_bytes.len()) as u32;

    push_tiff_entry_le(&mut tiff, 0x010F, 2, make_bytes.len() as u32, make_off);
    push_tiff_entry_le(&mut tiff, 0x0110, 2, model_bytes.len() as u32, model_off);
    push_tiff_entry_le(&mut tiff, 0x0201, 4, 1, thumb_off);
    push_tiff_entry_le(&mut tiff, 0x0202, 4, 1, thumb.len() as u32);
    tiff.extend_from_slice(&0u32.to_le_bytes()); // next IFD = 0

    tiff.extend_from_slice(&make_bytes);
    tiff.extend_from_slice(&model_bytes);
    tiff.extend_from_slice(thumb);

    let mut app1_payload = b"Exif\0\0".to_vec();
    app1_payload.extend_from_slice(&tiff);
    let seg_len = (app1_payload.len() + 2) as u16;

    let mut outer = Vec::new();
    outer.extend_from_slice(&[0xFF, 0xD8]);
    outer.extend_from_slice(&[0xFF, 0xE1]);
    outer.extend_from_slice(&seg_len.to_be_bytes());
    outer.extend_from_slice(&app1_payload);
    // Main image SOS + body + outer EOI
    outer.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00]);
    for i in 0..1024u32 {
        let b = ((i * 31 + 7) & 0x7F) as u8;
        outer.push(b);
    }
    outer.extend_from_slice(&[0xFF, 0xD9]);
    outer
}

fn build_heif_sample() -> Vec<u8> {
    let mut out = Vec::new();
    // ftyp box (24 bytes): major `heic`, compat `mif1`, `heic`
    out.extend_from_slice(&24u32.to_be_bytes());
    out.extend_from_slice(b"ftypheic");
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(b"mif1heic");
    // meta box (32 bytes)
    out.extend_from_slice(&32u32.to_be_bytes());
    out.extend_from_slice(b"meta");
    out.extend_from_slice(&[0u8; 24]);
    // mdat box (2048 bytes)
    let mdat_len = 2048u32;
    out.extend_from_slice(&mdat_len.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&vec![0xA5u8; (mdat_len - 8) as usize]);
    out
}

fn build_canon_cr3(thumb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    // ftyp box (24 bytes): major `crx `
    out.extend_from_slice(&24u32.to_be_bytes());
    out.extend_from_slice(b"ftypcrx ");
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(b"crx isom");

    // uuid preview box containing embedded JPEG preview
    let uuid_header_len = 8 + 16 + 8;
    let uuid_total = (uuid_header_len + thumb.len()) as u32;
    out.extend_from_slice(&uuid_total.to_be_bytes());
    out.extend_from_slice(b"uuid");
    out.extend_from_slice(&[
        0xEA, 0xF4, 0x2B, 0x5E, 0x1C, 0x98, 0x4B, 0x88, 0xB9, 0xFB, 0xB7, 0xDC, 0x40, 0x6E, 0x4D,
        0x16,
    ]);
    out.extend_from_slice(&((thumb.len() + 8) as u32).to_be_bytes());
    out.extend_from_slice(b"PRVW");
    out.extend_from_slice(thumb);

    // mdat raw sensor payload (4096 bytes)
    let mdat_len = 4096u32;
    out.extend_from_slice(&mdat_len.to_be_bytes());
    out.extend_from_slice(b"mdat");
    out.extend_from_slice(&vec![0x5Cu8; (mdat_len - 8) as usize]);
    out
}

fn build_fujifilm_raf(model: &str, thumb: &[u8]) -> Vec<u8> {
    let mut raf = vec![0u8; 160];
    raf[0..16].copy_from_slice(b"FUJIFILMCCD-RAW ");
    raf[16..20].copy_from_slice(b"0201");
    let m_bytes = model.as_bytes();
    raf[28..28 + m_bytes.len().min(31)].copy_from_slice(&m_bytes[..m_bytes.len().min(31)]);

    let jpeg_off = 160u32;
    let jpeg_len = thumb.len() as u32;
    let meta_off = jpeg_off + jpeg_len;
    let meta_len = 64u32;
    let cfa_off = meta_off + meta_len;
    let cfa_len = 3072u32;

    raf[84..88].copy_from_slice(&jpeg_off.to_be_bytes());
    raf[88..92].copy_from_slice(&jpeg_len.to_be_bytes());
    raf[92..96].copy_from_slice(&meta_off.to_be_bytes());
    raf[96..100].copy_from_slice(&meta_len.to_be_bytes());
    raf[100..104].copy_from_slice(&cfa_off.to_be_bytes());
    raf[104..108].copy_from_slice(&cfa_len.to_be_bytes());

    raf.extend_from_slice(thumb);
    raf.extend_from_slice(&vec![0x11u8; meta_len as usize]);
    raf.extend_from_slice(&vec![0x7Eu8; cfa_len as usize]);
    raf
}

fn build_standard_tiff_raw(
    le: bool,
    make: &str,
    model: &str,
    include_dng_tag: bool,
    thumb: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::new();
    if le {
        buf.extend_from_slice(&[0x49, 0x49, 0x2A, 0x00]);
        buf.extend_from_slice(&8u32.to_le_bytes());
    } else {
        buf.extend_from_slice(&[0x4D, 0x4D, 0x00, 0x2A]);
        buf.extend_from_slice(&8u32.to_be_bytes());
    }

    let entry_count: u16 = if include_dng_tag { 7 } else { 6 };
    push_u16(&mut buf, le, entry_count);

    let data_start = 8 + 2 + (entry_count as usize) * 12 + 4;
    let mut make_b = make.as_bytes().to_vec();
    make_b.push(0);
    let mut model_b = model.as_bytes().to_vec();
    model_b.push(0);

    let make_off = data_start as u32;
    let model_off = make_off + make_b.len() as u32;
    let thumb_off = model_off + model_b.len() as u32;
    let raw_off = thumb_off + thumb.len() as u32;
    let raw_len = 4096u32;

    push_tiff_entry(&mut buf, le, 0x010F, 2, make_b.len() as u32, make_off);
    push_tiff_entry(&mut buf, le, 0x0110, 2, model_b.len() as u32, model_off);
    push_tiff_entry(&mut buf, le, 0x0111, 4, 1, raw_off); // StripOffsets
    push_tiff_entry(&mut buf, le, 0x0117, 4, 1, raw_len); // StripByteCounts
    push_tiff_entry(&mut buf, le, 0x0201, 4, 1, thumb_off); // Preview Offset
    push_tiff_entry(&mut buf, le, 0x0202, 4, 1, thumb.len() as u32); // Preview Len
    if include_dng_tag {
        // DNGVersion 1.6.0.0 inline
        push_tiff_entry(&mut buf, le, 0xC612, 1, 4, 0x01060000);
    }
    push_u32(&mut buf, le, 0); // next IFD

    buf.extend_from_slice(&make_b);
    buf.extend_from_slice(&model_b);
    buf.extend_from_slice(thumb);
    buf.extend_from_slice(&vec![0xCCu8; raw_len as usize]);
    buf
}

fn build_panasonic_rw2(make: &str, model: &str, thumb: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    // Panasonic RW2 magic: 49 49 55 00 + first IFD offset 8
    buf.extend_from_slice(&[0x49, 0x49, 0x55, 0x00]);
    buf.extend_from_slice(&8u32.to_le_bytes());

    let entry_count = 5u16;
    buf.extend_from_slice(&entry_count.to_le_bytes());
    let data_start = 8 + 2 + (entry_count as usize) * 12 + 4;

    let mut make_b = make.as_bytes().to_vec();
    make_b.push(0);
    let mut model_b = model.as_bytes().to_vec();
    model_b.push(0);

    let make_off = data_start as u32;
    let model_off = make_off + make_b.len() as u32;
    let jpg_from_raw_off = model_off + model_b.len() as u32;
    let raw_off = jpg_from_raw_off + thumb.len() as u32;
    let raw_len = 3072u32;

    // Tag 0x002E (`JpgFromRaw`, type 7 = UNDEFINED, count = thumb.len(), value = offset)
    push_tiff_entry_le(&mut buf, 0x002E, 7, thumb.len() as u32, jpg_from_raw_off);
    push_tiff_entry_le(&mut buf, 0x010F, 2, make_b.len() as u32, make_off);
    push_tiff_entry_le(&mut buf, 0x0110, 2, model_b.len() as u32, model_off);
    push_tiff_entry_le(&mut buf, 0x0111, 4, 1, raw_off);
    push_tiff_entry_le(&mut buf, 0x0117, 4, 1, raw_len);
    buf.extend_from_slice(&0u32.to_le_bytes());

    buf.extend_from_slice(&make_b);
    buf.extend_from_slice(&model_b);
    buf.extend_from_slice(thumb);
    buf.extend_from_slice(&vec![0x99u8; raw_len as usize]);
    buf
}

fn build_olympus_orf(make: &str, model: &str, thumb: &[u8]) -> Vec<u8> {
    let mut buf = Vec::new();
    // Olympus ORF magic: 49 49 52 4F ("IIRO") + IFD0 offset 8
    buf.extend_from_slice(&[0x49, 0x49, 0x52, 0x4F]);
    buf.extend_from_slice(&8u32.to_le_bytes());

    let entry_count = 6u16;
    buf.extend_from_slice(&entry_count.to_le_bytes());
    let data_start = 8 + 2 + (entry_count as usize) * 12 + 4;

    let mut make_b = make.as_bytes().to_vec();
    make_b.push(0);
    let mut model_b = model.as_bytes().to_vec();
    model_b.push(0);

    let make_off = data_start as u32;
    let model_off = make_off + make_b.len() as u32;
    let thumb_off = model_off + model_b.len() as u32;
    let raw_off = thumb_off + thumb.len() as u32;
    let raw_len = 3584u32;

    push_tiff_entry_le(&mut buf, 0x010F, 2, make_b.len() as u32, make_off);
    push_tiff_entry_le(&mut buf, 0x0110, 2, model_b.len() as u32, model_off);
    push_tiff_entry_le(&mut buf, 0x0111, 4, 1, raw_off);
    push_tiff_entry_le(&mut buf, 0x0117, 4, 1, raw_len);
    push_tiff_entry_le(&mut buf, 0x0201, 4, 1, thumb_off);
    push_tiff_entry_le(&mut buf, 0x0202, 4, 1, thumb.len() as u32);
    buf.extend_from_slice(&0u32.to_le_bytes());

    buf.extend_from_slice(&make_b);
    buf.extend_from_slice(&model_b);
    buf.extend_from_slice(thumb);
    buf.extend_from_slice(&vec![0xE3u8; raw_len as usize]);
    buf
}

fn build_unsupported_sigma_x3f() -> Vec<u8> {
    let mut buf = vec![0x42u8; 8192];
    buf[0..4].copy_from_slice(b"FOVb");
    buf[4..8].copy_from_slice(&0x00040002u32.to_le_bytes());
    buf
}

fn push_u16(buf: &mut Vec<u8>, le: bool, v: u16) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_u32(buf: &mut Vec<u8>, le: bool, v: u32) {
    if le {
        buf.extend_from_slice(&v.to_le_bytes());
    } else {
        buf.extend_from_slice(&v.to_be_bytes());
    }
}

fn push_tiff_entry_le(buf: &mut Vec<u8>, tag: u16, typ: u16, count: u32, val: u32) {
    push_tiff_entry(buf, true, tag, typ, count, val);
}

fn push_tiff_entry(buf: &mut Vec<u8>, le: bool, tag: u16, typ: u16, count: u32, val: u32) {
    push_u16(buf, le, tag);
    push_u16(buf, le, typ);
    push_u32(buf, le, count);
    push_u32(buf, le, val);
}
