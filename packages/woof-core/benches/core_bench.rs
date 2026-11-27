#![allow(clippy::expect_used)]

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use criterion::{BatchSize, BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use woof_core::archive::{ExtractLimits, extract_zip_safe};
use woof_core::hash::{hash_directory_tree, parse_sha256sums, sha256_file};
use woof_core::link::{LinkMode, materialize_tree};
use woof_core::lockfile::{LockedArtifact, LockedPackage, LockedSource, Lockfile};
use woof_core::manifest::{PackageKind, TargetRuntime};
use zip::write::SimpleFileOptions;

fn populate_luau_tree(root: &Path, file_count: usize) {
    fs::create_dir_all(root.join("src")).expect("mkdir src");
    for i in 0..file_count {
        let dir = root.join("src").join(format!("mod_{}", i / 20));
        fs::create_dir_all(&dir).expect("mkdir subdir");
        let body = format!(
            "--!strict\nlocal M = {{}}\nfunction M.compute_{i}(x: number): number\n\treturn x + {i}\nend\nreturn M\n"
        );
        fs::write(dir.join(format!("file_{i}.luau")), body).expect("write luau");
    }
}

fn build_luau_zip(zip_path: &Path, file_count: usize) {
    let f = File::create(zip_path).expect("create zip");
    let mut writer = zip::ZipWriter::new(f);
    for i in 0..file_count {
        let name = format!("src/mod_{}/file_{i}.luau", i / 20);
        let body = format!(
            "--!strict\nlocal M = {{}}\nfunction M.compute_{i}(x: number): number\n\treturn x + {i}\nend\nreturn M\n"
        );
        writer.start_file(name, SimpleFileOptions::default()).expect("start entry");
        writer.write_all(body.as_bytes()).expect("write entry");
    }
    writer.finish().expect("finish zip");
}

fn bench_tree_hash(c: &mut Criterion) {
    let mut group = c.benchmark_group("hash_directory_tree");
    for count in [10usize, 100, 300] {
        let tmp = tempfile::tempdir().expect("tempdir");
        populate_luau_tree(tmp.path(), count);
        group.bench_with_input(BenchmarkId::from_parameter(count), &count, |b, _| {
            b.iter(|| hash_directory_tree(black_box(tmp.path())).expect("hash tree"));
        });
    }
    group.finish();
}

fn bench_hashing_and_checksums(c: &mut Criterion) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let file_1mb = tmp.path().join("payload.bin");
    fs::write(&file_1mb, vec![0xABu8; 1024 * 1024]).expect("write 1MB");

    c.bench_function("sha256_file_1mb", |b| {
        b.iter(|| sha256_file(black_box(&file_1mb)).expect("sha256"));
    });

    let mut sums = String::new();
    let sample_digest = "a1b2c3d4".repeat(8);
    for i in 0..50 {
        let _ = writeln!(sums, "{sample_digest}  package-{i}-1.0.0.zip");
    }
    c.bench_function("parse_sha256sums_50", |b| {
        b.iter(|| parse_sha256sums(black_box(&sums)));
    });
}

fn bench_extract_zip(c: &mut Criterion) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let zip_path = tmp.path().join("pkg-50.zip");
    build_luau_zip(&zip_path, 50);
    let limits = ExtractLimits::default();

    c.bench_function("extract_zip_safe_50_files", |b| {
        b.iter_batched(
            || tempfile::tempdir().expect("dest tempdir"),
            |dest| {
                extract_zip_safe(black_box(&zip_path), dest.path(), &limits, false)
                    .expect("extract");
            },
            BatchSize::SmallInput,
        );
    });
}

fn bench_materialize_hardlink_vs_copy(c: &mut Criterion) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let cas_tree = tmp.path().join("cas-tree");
    populate_luau_tree(&cas_tree, 100);

    let mut group = c.benchmark_group("materialize_tree_100_files");
    for (label, mode) in [("hardlink", LinkMode::Hardlink), ("copy", LinkMode::Copy)] {
        group.bench_function(label, |b| {
            b.iter_batched(
                || tempfile::tempdir_in(tmp.path()).expect("dest in same volume"),
                |dest| {
                    materialize_tree(black_box(&cas_tree), dest.path(), mode).expect("materialize");
                },
                BatchSize::SmallInput,
            );
        });
    }
    group.finish();
}

fn bench_lockfile_roundtrip(c: &mut Criterion) {
    let packages: Vec<LockedPackage> = (0..50)
        .map(|i| LockedPackage {
            id: format!("github:org/pkg-{i:02}@v1.0.0:pkg-{i:02}.zip"),
            alias: format!("pkg-{i:02}"),
            kind: PackageKind::Library,
            target: TargetRuntime::Luau,
            direct: i < 15,
            dev: false,
            source: LockedSource::Github {
                repo: format!("org/pkg-{i:02}"),
                tag: "v1.0.0".to_string(),
                asset: Some(format!("pkg-{i:02}.zip")),
                assets: Vec::new(),
                strip_prefix: false,
            },
            artifacts: vec![LockedArtifact {
                filename: format!("pkg-{i:02}.zip"),
                url: format!(
                    "https://github.com/org/pkg-{i:02}/releases/download/v1.0.0/pkg-{i:02}.zip"
                ),
                sha256: "0123456789abcdef".repeat(4),
            }],
            tree_sha256: "fedcba9876543210".repeat(4),
            package_dir: None,
            alias_target: None,
            subpath: Some("src".to_string()),
            entry: Some("src/init.luau".to_string()),
            definitions: Vec::new(),
            dependencies: Vec::new(),
            dependency_aliases: std::collections::BTreeMap::new(),
        })
        .collect();

    let lock = Lockfile::new(packages);
    let rendered = lock.to_canonical_toml().expect("render lockfile");
    let tmp = tempfile::tempdir().expect("tempdir");
    let lock_path = tmp.path().join("woof.lock");
    fs::write(&lock_path, &rendered).expect("write lockfile");

    c.bench_function("lockfile_serialize_50_pkgs", |b| {
        b.iter(|| black_box(&lock).to_canonical_toml().expect("serialize"));
    });
    c.bench_function("lockfile_parse_50_pkgs", |b| {
        b.iter(|| Lockfile::load(black_box(&lock_path)).expect("load"));
    });
}

criterion_group!(
    benches,
    bench_tree_hash,
    bench_hashing_and_checksums,
    bench_extract_zip,
    bench_materialize_hardlink_vs_copy,
    bench_lockfile_roundtrip
);
criterion_main!(benches);
