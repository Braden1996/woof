use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use tar::{Archive as TarArchive, EntryType};
use zip::ZipArchive;

use crate::error::{Result, WoofError};

/// Extraction resource limits to mitigate zip-bomb / decompression denial-of-service attacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractLimits {
    /// Maximum total uncompressed bytes across the entire archive.
    pub max_total_bytes: u64,
    /// Maximum uncompressed bytes for a single file entry.
    pub max_file_bytes: u64,
    /// Maximum number of file/directory entries in the archive.
    pub max_files: usize,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_total_bytes: 256 * 1024 * 1024,
            max_file_bytes: 64 * 1024 * 1024,
            max_files: 20_000,
        }
    }
}

/// Detected archive format based on filename.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
    RawFile,
}

impl ArchiveKind {
    /// Detect archive format from filename extension.
    pub fn from_filename(filename: &str) -> Self {
        let path = Path::new(filename);
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
            Self::Zip
        } else if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("tgz"))
            || filename.to_ascii_lowercase().ends_with(".tar.gz")
        {
            Self::TarGz
        } else {
            Self::RawFile
        }
    }
}

/// Validate an archive member path against zip-slip, absolute paths, Windows drive prefixes,
/// Alternate Data Streams, reserved Windows device names, trailing dots/spaces, and NUL-byte
/// injection.
pub fn validate_archive_member_path(raw: &str, archive_name: &str) -> Result<PathBuf> {
    if raw.contains('\0') {
        return Err(WoofError::ArchiveSecurity {
            archive: archive_name.to_string(),
            reason: format!("entry path contains NUL byte: '{raw}'"),
        });
    }

    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return Err(WoofError::ArchiveSecurity {
            archive: archive_name.to_string(),
            reason: format!("absolute path rejected: '{raw}'"),
        });
    }

    // Reject Windows drive letters like `C:foo` or `C:/foo` on every platform.
    let bytes = normalized.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(WoofError::ArchiveSecurity {
            archive: archive_name.to_string(),
            reason: format!("drive-prefixed path rejected: '{raw}'"),
        });
    }

    let mut clean = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name.to_string(),
                reason: format!("path traversal (`..`) rejected: '{raw}'"),
            });
        }
        if part.contains(':') {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name.to_string(),
                reason: format!("colon / Windows Alternate Data Stream rejected: '{raw}'"),
            });
        }
        if part.ends_with('.') || part.ends_with(' ') {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name.to_string(),
                reason: format!("trailing dot or space in path component rejected: '{raw}'"),
            });
        }
        if is_windows_reserved_name(part) {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name.to_string(),
                reason: format!("reserved Windows device name rejected: '{raw}'"),
            });
        }
        clean.push(part);
    }

    // Defense-in-depth check via std::path::Component.
    for comp in clean.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name.to_string(),
                reason: format!("disallowed path component rejected: '{raw}'"),
            });
        }
    }

    Ok(clean)
}

pub(crate) fn is_windows_reserved_name(component: &str) -> bool {
    let stem = component.split('.').next().unwrap_or(component);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Safely extract a `.zip` archive into `dest_dir` with zip-slip, symlink, and size guards.
pub fn extract_zip_safe(
    archive_path: &Path,
    dest_dir: &Path,
    limits: &ExtractLimits,
    strip_prefix: bool,
) -> Result<()> {
    let archive_name = archive_path.display().to_string();
    let file = File::open(archive_path).map_err(|e| WoofError::io(archive_path, e))?;
    let mut archive = ZipArchive::new(file).map_err(|e| WoofError::ArchiveExtract {
        archive: archive_name.clone(),
        message: e.to_string(),
    })?;

    if archive.len() > limits.max_files {
        return Err(WoofError::ArchiveSecurity {
            archive: archive_name,
            reason: format!(
                "archive contains {} entries, exceeding limit of {}",
                archive.len(),
                limits.max_files
            ),
        });
    }

    // Verify local headers match the central directory (mitigates zip header-mismatch spoofing).
    archive.validate_header_consistency().map_err(|e| WoofError::ArchiveSecurity {
        archive: archive_name.clone(),
        reason: format!("header consistency check failed: {e}"),
    })?;

    // Pre-pass: validate all paths, case-insensitive file collisions, and security attributes
    // before writing anything to disk.
    let mut validated_paths = Vec::with_capacity(archive.len());
    let mut seen_files_lower = std::collections::BTreeSet::new();
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(|e| WoofError::ArchiveExtract {
            archive: archive_name.clone(),
            message: e.to_string(),
        })?;
        let raw_name = entry
            .name()
            .map_err(|e| WoofError::ArchiveExtract {
                archive: archive_name.clone(),
                message: e.to_string(),
            })?
            .into_owned();
        if entry.is_symlink() {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name,
                reason: format!("symlink entry rejected: '{raw_name}'"),
            });
        }
        if let Some(mode) = entry.unix_mode() {
            let file_type_bits = mode & 0o170_000;
            if file_type_bits == 0o120_000 {
                return Err(WoofError::ArchiveSecurity {
                    archive: archive_name,
                    reason: format!("symlink entry rejected: '{raw_name}'"),
                });
            }
            if matches!(file_type_bits, 0o010_000 | 0o020_000 | 0o060_000 | 0o140_000) {
                return Err(WoofError::ArchiveSecurity {
                    archive: archive_name,
                    reason: format!("special device/FIFO entry rejected: '{raw_name}'"),
                });
            }
        }
        let rel = validate_archive_member_path(&raw_name, &archive_name)?;
        if !entry.is_dir() && !rel.as_os_str().is_empty() {
            let folded = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
            if !seen_files_lower.insert(folded) {
                return Err(WoofError::ArchiveSecurity {
                    archive: archive_name,
                    reason: format!(
                        "duplicate or case-colliding file entry rejected: '{raw_name}'"
                    ),
                });
            }
        }
        validated_paths.push(rel);
    }

    let common_prefix = if strip_prefix { detect_single_top_dir(&validated_paths) } else { None };

    let mut total_bytes = 0u64;
    for (i, rel) in validated_paths.into_iter().enumerate() {
        let mut entry = archive.by_index(i).map_err(|e| WoofError::ArchiveExtract {
            archive: archive_name.clone(),
            message: e.to_string(),
        })?;

        let rel = strip_common_prefix(&rel, common_prefix.as_deref());
        if rel.as_os_str().is_empty() {
            continue;
        }

        let out_path = dest_dir.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| WoofError::io(&out_path, e))?;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
        }

        let written = copy_bounded(&mut entry, &out_path, limits, total_bytes, &archive_name)?;
        total_bytes = total_bytes.saturating_add(written);
    }

    Ok(())
}

/// Safely extract a `.tar.gz` / `.tgz` archive into `dest_dir` with path-traversal,
/// symlink/hardlink, and size guards.
pub fn extract_tar_gz_safe(
    archive_path: &Path,
    dest_dir: &Path,
    limits: &ExtractLimits,
    strip_prefix: bool,
) -> Result<()> {
    let archive_name = archive_path.display().to_string();

    // If strip_prefix is requested, perform a quick validation & prefix scan first.
    let common_prefix =
        if strip_prefix { scan_tar_gz_common_prefix(archive_path, &archive_name)? } else { None };

    let file = File::open(archive_path).map_err(|e| WoofError::io(archive_path, e))?;
    let mut archive = TarArchive::new(GzDecoder::new(file));

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut seen_files_lower = std::collections::BTreeSet::new();

    for entry_res in archive.entries().map_err(|e| WoofError::ArchiveExtract {
        archive: archive_name.clone(),
        message: e.to_string(),
    })? {
        file_count += 1;
        if file_count > limits.max_files {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name,
                reason: format!("archive exceeds maximum entry limit of {}", limits.max_files),
            });
        }

        let mut entry = entry_res.map_err(|e| WoofError::ArchiveExtract {
            archive: archive_name.clone(),
            message: e.to_string(),
        })?;

        let entry_type = entry.header().entry_type();
        let raw_path = entry
            .path()
            .map_err(|e| WoofError::ArchiveExtract {
                archive: archive_name.clone(),
                message: e.to_string(),
            })?
            .to_string_lossy()
            .into_owned();

        match entry_type {
            EntryType::Regular | EntryType::Continuous | EntryType::Directory => {}
            EntryType::Symlink | EntryType::Link => {
                return Err(WoofError::ArchiveSecurity {
                    archive: archive_name,
                    reason: format!("symlink/hardlink entry rejected: '{raw_path}'"),
                });
            }
            EntryType::XGlobalHeader
            | EntryType::XHeader
            | EntryType::GNULongName
            | EntryType::GNULongLink => {
                continue;
            }
            other => {
                return Err(WoofError::ArchiveSecurity {
                    archive: archive_name,
                    reason: format!("disallowed tar entry type {other:?} for '{raw_path}'"),
                });
            }
        }

        let rel = validate_archive_member_path(&raw_path, &archive_name)?;
        let rel = strip_common_prefix(&rel, common_prefix.as_deref());
        if rel.as_os_str().is_empty() {
            continue;
        }

        let out_path = dest_dir.join(&rel);
        if entry_type == EntryType::Directory {
            fs::create_dir_all(&out_path).map_err(|e| WoofError::io(&out_path, e))?;
            continue;
        }

        let folded = rel.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        if !seen_files_lower.insert(folded) {
            return Err(WoofError::ArchiveSecurity {
                archive: archive_name,
                reason: format!("duplicate or case-colliding file entry rejected: '{raw_path}'"),
            });
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
        }

        let written = copy_bounded(&mut entry, &out_path, limits, total_bytes, &archive_name)?;
        total_bytes = total_bytes.saturating_add(written);
    }

    Ok(())
}

fn scan_tar_gz_common_prefix(archive_path: &Path, archive_name: &str) -> Result<Option<String>> {
    let scan_file = File::open(archive_path).map_err(|e| WoofError::io(archive_path, e))?;
    let mut scan_archive = TarArchive::new(GzDecoder::new(scan_file));
    let mut paths = Vec::new();
    for entry_res in scan_archive.entries().map_err(|e| WoofError::ArchiveExtract {
        archive: archive_name.to_string(),
        message: e.to_string(),
    })? {
        let entry = entry_res.map_err(|e| WoofError::ArchiveExtract {
            archive: archive_name.to_string(),
            message: e.to_string(),
        })?;
        let raw = entry
            .path()
            .map_err(|e| WoofError::ArchiveExtract {
                archive: archive_name.to_string(),
                message: e.to_string(),
            })?
            .to_string_lossy()
            .into_owned();
        paths.push(validate_archive_member_path(&raw, archive_name)?);
    }
    Ok(detect_single_top_dir(&paths))
}

/// Extract an archive or copy a raw file into `dest_dir`.
pub fn materialize_artifact_to_dir(
    blob_path: &Path,
    filename: &str,
    dest_dir: &Path,
    limits: &ExtractLimits,
    strip_prefix: bool,
) -> Result<()> {
    match ArchiveKind::from_filename(filename) {
        ArchiveKind::Zip => extract_zip_safe(blob_path, dest_dir, limits, strip_prefix),
        ArchiveKind::TarGz => extract_tar_gz_safe(blob_path, dest_dir, limits, strip_prefix),
        ArchiveKind::RawFile => {
            let safe_rel = validate_archive_member_path(filename, filename)?;
            let out_path = dest_dir.join(safe_rel);
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
            }
            fs::copy(blob_path, &out_path).map_err(|e| WoofError::io(&out_path, e))?;
            Ok(())
        }
    }
}

fn copy_bounded<R: Read>(
    reader: &mut R,
    out_path: &Path,
    limits: &ExtractLimits,
    already_written: u64,
    archive_name: &str,
) -> Result<u64> {
    let remaining_total = limits.max_total_bytes.saturating_sub(already_written);
    let cap = limits.max_file_bytes.min(remaining_total);

    let mut out = File::create(out_path).map_err(|e| WoofError::io(out_path, e))?;
    let mut limited = reader.take(cap.saturating_add(1));
    let written = io::copy(&mut limited, &mut out).map_err(|e| WoofError::io(out_path, e))?;

    if written > cap {
        let _ = fs::remove_file(out_path);
        return Err(WoofError::ArchiveSecurity {
            archive: archive_name.to_string(),
            reason: format!(
                "decompressed size exceeded safety limit ({} bytes max per file, {} bytes max total)",
                limits.max_file_bytes, limits.max_total_bytes
            ),
        });
    }
    Ok(written)
}

fn detect_single_top_dir(paths: &[PathBuf]) -> Option<String> {
    let mut top: Option<String> = None;
    for p in paths {
        let mut comps = p.components();
        let Some(Component::Normal(first)) = comps.next() else {
            continue;
        };
        let first_str = first.to_string_lossy().into_owned();
        if let Some(existing) = &top {
            if existing != &first_str {
                return None;
            }
        } else {
            top = Some(first_str);
        }
    }
    top
}

fn strip_common_prefix(rel: &Path, prefix: Option<&str>) -> PathBuf {
    let Some(prefix) = prefix else {
        return rel.to_path_buf();
    };
    rel.strip_prefix(prefix).map_or_else(|_| rel.to_path_buf(), Path::to_path_buf)
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    #[test]
    fn rejects_zip_slip_and_windows_paths() {
        for bad in [
            "../evil.luau",
            "a/../../evil.luau",
            "..\\evil.luau",
            "/etc/passwd",
            "\\Windows\\System32\\cmd.exe",
            "C:\\evil.luau",
            "c:evil.luau",
            "good\0evil.luau",
        ] {
            assert!(
                validate_archive_member_path(bad, "test.zip").is_err(),
                "expected rejection for '{bad}'"
            );
        }
        assert_eq!(
            validate_archive_member_path("./src/init.luau", "test.zip").ok(),
            Some(PathBuf::from("src/init.luau"))
        );
    }

    #[test]
    fn rejects_malicious_zip_slip_archive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let zip_path = tmp.path().join("slip.zip");
        {
            let f = File::create(&zip_path).expect("create zip");
            let mut writer = zip::ZipWriter::new(f);
            writer.start_file("../escape.luau", SimpleFileOptions::default()).expect("start file");
            writer.write_all(b"return 1").expect("write");
            writer.finish().expect("finish");
        }
        let dest = tmp.path().join("out");
        let err = extract_zip_safe(&zip_path, &dest, &ExtractLimits::default(), false)
            .expect_err("must reject zip-slip");
        assert!(matches!(err, WoofError::ArchiveSecurity { .. }));
        assert!(!tmp.path().join("escape.luau").exists());
    }

    #[test]
    fn rejects_zip_symlink_entry() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let zip_path = tmp.path().join("symlink.zip");
        {
            let f = File::create(&zip_path).expect("create zip");
            let mut writer = zip::ZipWriter::new(f);
            writer
                .add_symlink("link.luau", "/etc/passwd", SimpleFileOptions::default())
                .expect("add symlink");
            writer.finish().expect("finish");
        }
        let dest = tmp.path().join("out");
        let err = extract_zip_safe(&zip_path, &dest, &ExtractLimits::default(), false)
            .expect_err("must reject symlink");
        assert!(matches!(err, WoofError::ArchiveSecurity { .. }));
    }

    #[test]
    fn enforces_zip_bomb_size_limit() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let zip_path = tmp.path().join("bomb.zip");
        {
            let f = File::create(&zip_path).expect("create zip");
            let mut writer = zip::ZipWriter::new(f);
            writer.start_file("big.luau", SimpleFileOptions::default()).expect("start file");
            writer.write_all(&vec![b'a'; 4096]).expect("write");
            writer.finish().expect("finish");
        }
        let dest = tmp.path().join("out");
        let limits = ExtractLimits { max_total_bytes: 1024, max_file_bytes: 1024, max_files: 10 };
        let err = extract_zip_safe(&zip_path, &dest, &limits, false)
            .expect_err("must reject oversized entry");
        assert!(matches!(err, WoofError::ArchiveSecurity { .. }));
    }

    #[test]
    fn rejects_malicious_tar_gz_symlink() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let tgz_path = tmp.path().join("evil.tar.gz");
        {
            let file = File::create(&tgz_path).expect("create tgz");
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_link(&mut header, "evil-link.luau", "/etc/passwd")
                .expect("append symlink");
            builder.finish().expect("finish tar");
        }
        let dest = tmp.path().join("out");
        let err = extract_tar_gz_safe(&tgz_path, &dest, &ExtractLimits::default(), false)
            .expect_err("must reject tar symlink");
        assert!(matches!(err, WoofError::ArchiveSecurity { .. }));
    }
}
