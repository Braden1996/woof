//! Deterministic release archives built from a package manifest.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};

use serde::Serialize;
use tempfile::NamedTempFile;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

use crate::archive::{ExtractLimits, extract_zip_safe, validate_archive_member_path};
use crate::error::{Result, WoofError};
use crate::hash::{sha256_file, to_posix_path};
use crate::link::is_reparse_or_symlink;
use crate::manifest::{DependencySpec, MANIFEST_FILENAME, Manifest, PackageKind, PackageSection};

/// Options for packing the package in a project's root manifest.
#[derive(Debug, Default)]
pub struct PackOptions {
    /// Explicit ZIP output path.
    pub out: Option<PathBuf>,
    /// Directory for the default ZIP filename.
    pub out_dir: Option<PathBuf>,
    /// Include source files ending in .spec.luau or .test.luau.
    pub include_tests: bool,
    /// Additional files, resolved against the manifest directory.
    pub include: Vec<PathBuf>,
    /// Output path for the release checksums.
    pub sha256sums: Option<PathBuf>,
    /// Additional release files to hash alongside the archive.
    pub extra_artifacts: Vec<PathBuf>,
}

/// Files written by a successful pack operation.
#[derive(Debug)]
pub struct PackReport {
    pub archive: PathBuf,
    pub sha256sums: Option<PathBuf>,
}

#[derive(Serialize)]
struct ReleaseManifest<'a> {
    package: PackageSection,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    dependencies: &'a BTreeMap<String, DependencySpec>,
}

type Files = BTreeMap<String, PathBuf>;

/// Package the root manifest into a reproducible, safely extractable ZIP.
pub fn pack(project_root: &Path, options: &PackOptions) -> Result<PackReport> {
    if options.out.is_some() && options.out_dir.is_some() {
        return Err(invalid("--out and --out-dir cannot be used together"));
    }
    if options.sha256sums.is_none() && !options.extra_artifacts.is_empty() {
        return Err(invalid("--extra-artifact requires --sha256sums"));
    }

    let root = project_root.canonicalize().map_err(|e| WoofError::io(project_root, e))?;
    let manifest_path = root.join(MANIFEST_FILENAME);
    let manifest = Manifest::load(&manifest_path)?;
    let package = manifest.package.ok_or_else(|| invalid("woof pack requires a [package] section"))?;
    let filename = archive_filename(&package)?;
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| options.out_dir.as_deref().unwrap_or_else(|| Path::new(".")).join(filename));
    let archive = output_path(&out)?;
    let sums = options.sha256sums.as_deref().map(output_path).transpose()?;
    if sums.as_ref().is_some_and(|path| same_path(path, &archive)) {
        return Err(invalid("the archive and checksums must have different output paths"));
    }
    let outputs: Vec<_> = std::iter::once(archive.as_path()).chain(sums.as_deref()).collect();
    reject_output_input(&manifest_path, &outputs)?;

    let (package, files) = collect_files(&root, package, options, &outputs)?;
    let release_manifest = ReleaseManifest { package, dependencies: &manifest.dependencies };
    let zip = stage_zip(&archive, &files, &release_manifest)?;

    let staged_sums = if let Some(sums) = &sums {
        Some(stage_checksums(sums, &archive, zip.path(), &options.extra_artifacts, &outputs)?)
    } else {
        None
    };
    zip.persist(&archive).map_err(|e| WoofError::io(&out, e.error))?;
    if let Some((staged, path)) = staged_sums.zip(sums) {
        staged.persist(&path).map_err(|e| WoofError::io(path, e.error))?;
    }

    Ok(PackReport { archive: out, sha256sums: options.sha256sums.clone() })
}

fn archive_filename(package: &PackageSection) -> Result<String> {
    for (field, value) in [("name", &package.name), ("version", &package.version)] {
        if !value.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._+".contains(&b))
            || value.ends_with('.')
        {
            return Err(invalid(format!("[package].{field} must be a portable filename component: '{value}'")));
        }
    }
    let filename = format!("{}-{}.zip", package.name, package.version);
    validate_archive_member_path(&filename, MANIFEST_FILENAME)?;
    Ok(filename)
}

fn collect_files(
    root: &Path,
    mut package: PackageSection,
    options: &PackOptions,
    outputs: &[&Path],
) -> Result<(PackageSection, Files)> {
    let mut files = Files::new();
    let entry = package.entry.as_deref().map(package_relative_path).transpose()?;
    let source = if package.kind == PackageKind::Types {
        if package.definitions.is_empty() {
            return Err(invalid("a types package requires [package].definitions"));
        }
        None
    } else {
        let entry = entry.as_deref().ok_or_else(|| invalid("a source package requires [package].entry"))?;
        Some(source_directory(entry))
    };

    if let Some(entry) = &entry {
        if !options.include_tests && is_test(entry) {
            return Err(invalid("[package].entry points to a test file; use --include-tests to pack it"));
        }
        package.entry = Some(add_file(&mut files, root, entry, source, outputs)?);
    }
    if let Some(source) = source {
        collect_source(&mut files, root, source, options.include_tests, outputs)?;
    }
    for definition in &mut package.definitions {
        let rel = package_relative_path(definition)?;
        if !options.include_tests && is_test(&rel) {
            return Err(invalid("[package].definitions points to a test file; use --include-tests to pack it"));
        }
        *definition = add_file(&mut files, root, &rel, source, outputs)?;
    }
    for name in ["LICENSE", "README.md"] {
        if root.join(name).symlink_metadata().is_ok() {
            add_file(&mut files, root, Path::new(name), None, outputs)?;
        }
    }
    for include in &options.include {
        let rel = package_relative_path(path_str(include)?)?;
        if !options.include_tests && is_test(&rel) {
            return Err(invalid("an --include path points to a test file; use --include-tests to pack it"));
        }
        add_file(&mut files, root, &rel, source, outputs)?;
    }
    Ok((package, files))
}

fn source_directory(entry: &Path) -> &Path {
    let parent = entry.parent().unwrap_or_else(|| Path::new(""));
    parent.ancestors().find(|dir| dir.file_name() == Some(OsStr::new("src"))).unwrap_or(parent)
}

fn collect_source(files: &mut Files, root: &Path, source: &Path, include_tests: bool, outputs: &[&Path]) -> Result<()> {
    let source_root = root.join(source);
    let root_source = source.as_os_str().is_empty();
    let walk = WalkDir::new(&source_root).min_depth(1).follow_links(false);
    for item in walk.into_iter().filter_entry(|item| {
        !matches!(item.file_name().to_str(), Some(".git" | "luau_packages" | ".woof-store"))
            && (!root_source || !item.file_name().as_encoded_bytes().starts_with(b"."))
    }) {
        let item = item.map_err(|e| WoofError::io(&source_root, io::Error::other(e)))?;
        let path = item.path();
        if outputs.iter().any(|output| same_path(path, output)) {
            continue;
        }
        if is_reparse_or_symlink(path)? {
            return Err(invalid(format!("cannot package a link: '{}'", path.display())));
        }
        if item.file_type().is_dir() || (!include_tests && is_test(path)) {
            continue;
        }
        if root_source && !matches!(path.extension().and_then(OsStr::to_str), Some("lua" | "luau")) {
            continue;
        }
        if !item.file_type().is_file() {
            return Err(invalid(format!("expected a regular file: '{}'", path.display())));
        }
        let rel = path.strip_prefix(&source_root).map_err(|e| WoofError::io(path, io::Error::other(e)))?;
        insert_file(files, &Path::new("src").join(rel), path.to_path_buf())?;
    }
    Ok(())
}

fn add_file(files: &mut Files, root: &Path, rel: &Path, source: Option<&Path>, outputs: &[&Path]) -> Result<String> {
    let path = root.join(rel);
    reject_output_input(&path, outputs)?;
    for ancestor in rel.ancestors().take_while(|p| !p.as_os_str().is_empty()) {
        if is_reparse_or_symlink(&root.join(ancestor))? {
            return Err(invalid(format!("cannot package a link: '{}'", root.join(ancestor).display())));
        }
    }
    if !path.is_file() {
        return Err(invalid(format!("expected a regular file: '{}'", path.display())));
    }
    let member = source.and_then(|src| rel.strip_prefix(src).ok()).map(|rel| Path::new("src").join(rel));
    insert_file(files, member.as_deref().unwrap_or(rel), path)
}

fn insert_file(files: &mut Files, member: &Path, path: PathBuf) -> Result<String> {
    let raw = path_str(member)?;
    #[cfg(not(windows))]
    if raw.contains('\\') {
        return Err(invalid(format!("backslash in filename: '{raw}'")));
    }
    let name = to_posix_path(&package_relative_path(raw)?);
    if name.eq_ignore_ascii_case(MANIFEST_FILENAME) {
        return Err(invalid(format!("'{name}' conflicts with the generated manifest")));
    }
    match files.entry(name.clone()) {
        Entry::Vacant(entry) => {
            entry.insert(path);
        }
        Entry::Occupied(entry) if same_path(entry.get(), &path) => {}
        Entry::Occupied(_) => return Err(invalid(format!("multiple files map to '{name}'"))),
    }
    Ok(name)
}

fn stage_zip(path: &Path, files: &Files, manifest: &ReleaseManifest<'_>) -> Result<NamedTempFile> {
    let manifest_text = toml::to_string(manifest)?;
    let limits = ExtractLimits::default();
    let mut names: Vec<_> = files.keys().map(String::as_str).chain([MANIFEST_FILENAME]).collect();
    names.sort_unstable();
    if names.len() > limits.max_files {
        return Err(invalid(format!("archive exceeds the {} entry limit", limits.max_files)));
    }
    let mut temp = output_tempfile(path)?;
    let mut writer = zip::ZipWriter::new(temp.as_file_mut());
    let options = SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::default())
        .unix_permissions(0o644);
    let zip_error = |error| invalid(format!("failed to write ZIP '{}': {error}", path.display()));
    let mut remaining = limits.max_total_bytes;
    for name in names {
        writer.start_file(name, options).map_err(zip_error)?;
        let limit = remaining.min(limits.max_file_bytes);
        let written = if let Some(source) = files.get(name) {
            let file = File::open(source).map_err(|e| WoofError::io(source, e))?;
            io::copy(&mut file.take(limit + 1), &mut writer).map_err(|e| WoofError::io(source, e))?
        } else {
            writer.write_all(manifest_text.as_bytes()).map_err(|e| WoofError::io(path, e))?;
            manifest_text.len() as u64
        };
        remaining = remaining
            .checked_sub(written)
            .filter(|_| written <= limit)
            .ok_or_else(|| invalid(format!("'{name}' exceeds the ZIP extraction size limits")))?;
    }
    writer.finish().map_err(zip_error)?;

    let verified = tempfile::tempdir().map_err(|e| WoofError::io(std::env::temp_dir(), e))?;
    extract_zip_safe(temp.path(), verified.path(), &limits, false)?;
    verify_local_dependencies(verified.path(), manifest.dependencies)?;
    Ok(temp)
}

fn verify_local_dependencies(root: &Path, dependencies: &BTreeMap<String, DependencySpec>) -> Result<()> {
    let root = root.canonicalize().map_err(|e| WoofError::io(root, e))?;
    let mut pending = Vec::new();
    let mut visited = BTreeSet::from([root.clone()]);
    collect_local_dependency_dirs(&root, &root, dependencies, &mut pending)?;
    while let Some(dir) = pending.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        // Like resolution, inspect production edges of any bundled package manifest.
        // Dev dependencies are not part of the released dependency graph.
        let manifest_path = dir.join(MANIFEST_FILENAME);
        if manifest_path.is_file() {
            let manifest = Manifest::load(&manifest_path)?;
            collect_local_dependency_dirs(&root, &dir, &manifest.dependencies, &mut pending)?;
        }
    }
    Ok(())
}

fn collect_local_dependency_dirs(
    root: &Path,
    declaring_dir: &Path,
    dependencies: &BTreeMap<String, DependencySpec>,
    pending: &mut Vec<PathBuf>,
) -> Result<()> {
    for (alias, spec) in dependencies {
        let Some(path) = &spec.path else { continue };
        let Some(dir) =
            declaring_dir.join(path).canonicalize().ok().filter(|dir| dir.starts_with(root) && dir.is_dir())
        else {
            let manifest_path = declaring_dir.strip_prefix(root).unwrap_or(declaring_dir).join(MANIFEST_FILENAME);
            return Err(invalid(format!(
                "local dependency '{alias}' declared in '{}' points to '{path}', which is not a directory inside the packed archive; include its files at that path or use a release dependency",
                manifest_path.display()
            )));
        };
        pending.push(dir);
    }
    Ok(())
}

fn stage_checksums(
    path: &Path,
    archive: &Path,
    staged_zip: &Path,
    artifacts: &[PathBuf],
    outputs: &[&Path],
) -> Result<NamedTempFile> {
    let mut hashes = BTreeMap::new();
    hashes.insert(checksum_name(archive)?, sha256_file(staged_zip)?);
    for artifact in artifacts {
        let actual = artifact.canonicalize().map_err(|e| WoofError::io(artifact, e))?;
        reject_output_input(&actual, outputs)?;
        if !actual.is_file() {
            return Err(invalid(format!("expected a regular artifact file: '{}'", artifact.display())));
        }
        let name = checksum_name(artifact)?;
        if let Entry::Vacant(entry) = hashes.entry(name) {
            entry.insert(sha256_file(&actual)?);
        } else {
            return Err(invalid(format!("duplicate artifact filename: '{name}'")));
        }
    }
    let mut text = String::new();
    for (name, digest) in hashes {
        let _ = writeln!(text, "{digest}  {name}");
    }
    let mut temp = output_tempfile(path)?;
    temp.write_all(text.as_bytes()).map_err(|e| WoofError::io(path, e))?;
    Ok(temp)
}

fn checksum_name(path: &Path) -> Result<&str> {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| invalid(format!("expected a UTF-8 filename: '{}'", path.display())))?;
    if name.trim() != name || name.starts_with('*') || name.contains(['\\', '\r', '\n']) {
        return Err(invalid(format!("unsupported checksum filename: '{name}'")));
    }
    Ok(name)
}

fn package_relative_path(raw: &str) -> Result<PathBuf> {
    let rel = validate_archive_member_path(raw, MANIFEST_FILENAME)?;
    if rel.as_os_str().is_empty() {
        return Err(invalid(format!("expected a package-relative file path: '{raw}'")));
    }
    Ok(rel)
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| invalid(format!("path is not UTF-8: '{}'", path.display())))
}

fn is_test(path: &Path) -> bool {
    path.file_name().and_then(OsStr::to_str).is_some_and(|name| {
        let name = name.to_ascii_lowercase();
        name.ends_with(".spec.luau") || name.ends_with(".test.luau")
    })
}

fn output_path(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().ok_or_else(|| invalid(format!("expected an output filename: '{}'", path.display())))?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
    let dest = parent.canonicalize().map_err(|e| WoofError::io(parent, e))?.join(name);
    match dest.symlink_metadata() {
        Ok(meta) if !meta.is_file() || is_reparse_or_symlink(&dest)? => {
            Err(invalid(format!("expected a regular output file: '{}'", path.display())))
        }
        Ok(_) => Ok(dest),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(dest),
        Err(e) => Err(WoofError::io(path, e)),
    }
}

fn output_tempfile(path: &Path) -> Result<NamedTempFile> {
    let parent = path.parent().ok_or_else(|| invalid(format!("missing output directory: '{}'", path.display())))?;
    NamedTempFile::new_in(parent).map_err(|e| WoofError::io(parent, e))
}

fn reject_output_input(path: &Path, outputs: &[&Path]) -> Result<()> {
    if outputs.iter().any(|output| same_path(path, output)) {
        return Err(invalid(format!("output would overwrite input '{}'", path.display())));
    }
    Ok(())
}

fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) { a.as_os_str().eq_ignore_ascii_case(b.as_os_str()) } else { a == b }
}

fn invalid(message: impl Into<String>) -> WoofError {
    WoofError::InvalidOperation(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        fs::write(path, contents).expect("write fixture");
    }

    #[test]
    fn source_directory_uses_src_ancestor_or_entry_parent() {
        assert_eq!(source_directory(Path::new("packages/lib/src/api/init.luau")), Path::new("packages/lib/src"));
        assert_eq!(source_directory(Path::new("packages/other/lib/init.luau")), Path::new("packages/other/lib"));
        assert_eq!(source_directory(Path::new("init.luau")), Path::new(""));
    }

    #[test]
    fn packs_addon_and_binary_with_default_manifest_metadata() {
        for kind in ["addon", "binary"] {
            let tmp = tempfile::tempdir().expect("tempdir");
            let root = tmp.path();
            write(root, "main.luau", "return require('./shared/util')");
            write(root, "shared/util.luau", "return true");
            write(root, "woof.toml", &format!("[package]\nname = 'demo'\nkind = '{kind}'\nentry = 'main.luau'\n"));
            write(root, "woof.lock", "unrelated lock");
            let options = PackOptions { out_dir: Some(root.join("dist")), ..PackOptions::default() };
            let report = pack(root, &options).expect("pack source package");
            assert_eq!(report.archive, root.join("dist/demo-0.1.0.zip"));
            let extracted = root.join("extracted");
            extract_zip_safe(&report.archive, &extracted, &ExtractLimits::default(), false)
                .expect("safely extract ZIP");
            let package =
                Manifest::load(&extracted.join(MANIFEST_FILENAME)).expect("load manifest").package.expect("package");
            assert_eq!(package.kind.to_string(), kind);
            assert_eq!(package.target.to_string(), "luau");
            assert_eq!(package.entry.as_deref(), Some("src/main.luau"));
            assert!(extracted.join("src/shared/util.luau").is_file());
            assert!(!extracted.join("src/woof.lock").exists());
        }
    }

    #[test]
    fn rejects_invalid_package_metadata_and_missing_files() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let out = root.join("release.zip");
        let options = PackOptions { out: Some(out.clone()), ..PackOptions::default() };
        write(root, "src/init.luau", "return true");
        for (manifest, expected) in [
            ("[workspace]\nmembers = []", "[package]"),
            ("[package]\nname = ''", "name cannot be empty"),
            ("[package]\nname = 'bad/name'", "[package].name"),
            ("[package]\nname = 'valid'\nversion = '../1.2.3'", "[package].version"),
            ("[package]\nname = 'valid'\nkind = 'unknown'", "unknown variant"),
            ("[package]\nname = 'valid'\ntarget = 'unknown'", "unknown variant"),
            ("[package]\nname = 'valid'", "[package].entry"),
            ("[package]\nname = 'valid'\nkind = 'types'", "[package].definitions"),
            ("[package]\nname = 'valid'\nentry = '../init.luau'", "cannot traverse"),
            ("[package]\nname = 'valid'\nentry = 'missing.luau'", "missing.luau"),
            ("[package]\nname = 'valid'\nentry = 'src/init.luau'\ndefinitions = ['missing.d.luau']", "missing.d.luau"),
        ] {
            write(root, MANIFEST_FILENAME, manifest);
            let Err(error) = pack(root, &options) else { panic!("expected pack to reject {manifest}") };
            assert!(error.to_string().contains(expected), "{error}");
            assert!(!out.exists());
        }
    }

    #[test]
    fn rejects_case_collisions_with_the_extraction_guard() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        write(root, MANIFEST_FILENAME, "[package]\nname = 'demo'\nentry = 'lib/src/Init.luau'\n");
        write(root, "lib/src/Init.luau", "return true");
        write(root, "src/init.luau", "return false");
        let out = root.join("demo.zip");
        let options =
            PackOptions { out: Some(out.clone()), include: vec!["src/init.luau".into()], ..PackOptions::default() };
        assert!(
            matches!(pack(root, &options), Err(WoofError::ArchiveSecurity { reason, .. }) if reason.contains("case-colliding"))
        );
        assert!(!out.exists());
    }

    #[test]
    fn failed_checksum_validation_preserves_existing_release_outputs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        write(root, MANIFEST_FILENAME, "[package]\nname = 'demo'\nentry = 'src/init.luau'\n");
        write(root, "src/init.luau", "return true");
        write(root, "artifacts/demo.zip", "other artifact");
        write(root, "demo.zip", "existing archive");
        write(root, "SHA256SUMS", "existing checksums");
        let options = PackOptions {
            out: Some(root.join("demo.zip")),
            sha256sums: Some(root.join("SHA256SUMS")),
            extra_artifacts: vec![root.join("artifacts/demo.zip")],
            ..PackOptions::default()
        };
        let Err(error) = pack(root, &options) else { panic!("expected duplicate asset filename") };
        assert!(error.to_string().contains("duplicate artifact filename"));
        assert_eq!(fs::read_to_string(root.join("demo.zip")).expect("read existing archive"), "existing archive");
        assert_eq!(fs::read_to_string(root.join("SHA256SUMS")).expect("read existing checksums"), "existing checksums");
    }
}
