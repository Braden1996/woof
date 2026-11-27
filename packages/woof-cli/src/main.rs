use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand, ValueEnum};
use woof_core::ops::{self, InitOptions, InstallOptions, LockOptions};
use woof_core::{LinkMode, PackageKind, Store, TargetRuntime};

#[derive(Debug, Parser)]
#[command(
    name = "woof",
    version,
    about = "A hyper-fast, reliable, and secure standalone Luau package manager"
)]
struct Cli {
    /// Directory containing woof.toml (defaults to current working directory).
    #[arg(short = 'C', long = "manifest-dir", global = true)]
    manifest_dir: Option<PathBuf>,

    /// Override the global content-addressed store directory.
    #[arg(long = "store-dir", global = true, env = "WOOF_STORE_DIR")]
    store_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
#[allow(clippy::doc_markdown)]
enum Commands {
    /// Create a starter woof.toml manifest in the project directory.
    Init {
        /// Package name (defaults to directory name).
        #[arg(long)]
        name: Option<String>,

        /// Package kind.
        #[arg(long, value_enum, default_value_t = CliPackageKind::Library)]
        kind: CliPackageKind,

        /// Target Luau runtime.
        #[arg(long, value_enum, default_value_t = CliTargetRuntime::Luau)]
        target: CliTargetRuntime,

        /// Include a `[workspace]` section.
        #[arg(long)]
        workspace: bool,

        /// Overwrite an existing woof.toml.
        #[arg(long)]
        force: bool,
    },

    /// Resolve dependencies, verify SHA-256 checksums, and write woof.lock.
    Lock {
        /// Resolve strictly from the local CAS store without network access.
        #[arg(long)]
        offline: bool,
    },

    /// Install dependencies into luau_packages/, emit .woof-graph.json, and sync .luaurc.
    Install {
        /// Require woof.lock to exist and match woof.toml exactly without modifying it.
        #[arg(long)]
        frozen: bool,

        /// Do not access the network; install strictly from the warm local CAS store.
        #[arg(long)]
        offline: bool,

        /// Resolve and verify without writing luau_packages/, woof.lock, or .luaurc.
        #[arg(long)]
        dry_run: bool,

        /// Materialization link strategy.
        #[arg(long, value_enum, default_value_t = CliLinkMode::Auto)]
        link_mode: CliLinkMode,
    },

    /// Verify woof.lock consistency and materialized tree SHA-256 integrity.
    Check,

    /// Audit root and workspace woof.toml configs for version drift and security/config issues.
    Lint {
        /// Output diagnostics as JSON.
        #[arg(long)]
        json: bool,
    },

    /// Align mismatched dependency versions across workspace member woof.toml files.
    Sync {
        /// Report version mismatches and exit non-zero without editing any woof.toml files.
        #[arg(long)]
        check: bool,
    },

    /// Safely remove luau_packages/ (junction-safe) and prune woof-managed .luaurc aliases.
    Clean,

    /// Manage the global content-addressed store.
    Store {
        #[command(subcommand)]
        command: StoreCommands,
    },

    /// Wipe luau_packages/ (and optionally the entire global CAS store with --store).
    Nuke {
        /// Also delete the entire global CAS store directory.
        #[arg(long)]
        store: bool,
    },
}

#[derive(Debug, Clone, Copy, Subcommand)]
enum StoreCommands {
    /// Garbage-collect unreferenced blobs and trees from the global CAS store.
    Prune,
    /// Print the resolved path of the global CAS store.
    Path,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliPackageKind {
    Library,
    Binary,
    Types,
    Addon,
}

impl From<CliPackageKind> for PackageKind {
    fn from(value: CliPackageKind) -> Self {
        match value {
            CliPackageKind::Library => Self::Library,
            CliPackageKind::Binary => Self::Binary,
            CliPackageKind::Types => Self::Types,
            CliPackageKind::Addon => Self::Addon,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliTargetRuntime {
    Luau,
    Lune,
    Wow,
    Roblox,
}

impl From<CliTargetRuntime> for TargetRuntime {
    fn from(value: CliTargetRuntime) -> Self {
        match value {
            CliTargetRuntime::Luau => Self::Luau,
            CliTargetRuntime::Lune => Self::Lune,
            CliTargetRuntime::Wow => Self::Wow,
            CliTargetRuntime::Roblox => Self::Roblox,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliLinkMode {
    Auto,
    Hardlink,
    Copy,
}

impl From<CliLinkMode> for LinkMode {
    fn from(value: CliLinkMode) -> Self {
        match value {
            CliLinkMode::Auto => Self::Auto,
            CliLinkMode::Hardlink => Self::Hardlink,
            CliLinkMode::Copy => Self::Copy,
        }
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let project_root = match cli.manifest_dir {
        Some(dir) => dir,
        None => std::env::current_dir()?,
    };
    let store_dir = match cli.store_dir {
        Some(dir) => dir,
        None => Store::default_dir()?,
    };

    dispatch(cli.command, project_root, store_dir).await
}

async fn dispatch(command: Commands, project_root: PathBuf, store_dir: PathBuf) -> Result<()> {
    match command {
        Commands::Init { name, kind, target, workspace, force } => {
            let path = ops::init(
                &project_root,
                &InitOptions { name, kind: kind.into(), target: target.into(), workspace, force },
            )?;
            println!("Initialized {}", path.display());
        }

        Commands::Lock { offline } => {
            let store = Store::open(store_dir)?;
            let report = ops::lock(&project_root, &store, LockOptions { offline }).await?;
            println!(
                "Locked {} package(s) -> {}",
                report.package_count,
                report.lockfile_path.display()
            );
        }

        Commands::Install { frozen, offline, dry_run, link_mode } => {
            run_install(&project_root, store_dir, frozen, offline, dry_run, link_mode).await?;
        }

        Commands::Check => {
            let store = Store::open(store_dir)?;
            let report = ops::check(&project_root, &store).await?;
            println!(
                "OK: verified woof.lock and {} materialized package tree(s)",
                report.verified_packages
            );
        }

        Commands::Lint { json } => run_lint(&project_root, json)?,

        Commands::Sync { check } => run_sync(&project_root, check)?,

        Commands::Clean => {
            let store = Store::open(store_dir)?;
            let report = ops::clean(&project_root, &store)?;
            if report.removed_packages_dir {
                println!(
                    "Cleaned luau_packages/ (pruned {} managed .luaurc alias(es))",
                    report.pruned_aliases
                );
            } else {
                println!("Nothing to clean (luau_packages/ not present)");
            }
        }

        Commands::Store { command } => run_store(command, store_dir)?,

        Commands::Nuke { store: nuke_store } => {
            let store = Store::open(store_dir)?;
            ops::nuke(&project_root, &store, nuke_store)?;
            if nuke_store {
                println!("Nuked luau_packages/ and global CAS store ({})", store.root().display());
            } else {
                println!("Nuked luau_packages/ and managed .luaurc aliases");
            }
        }
    }

    Ok(())
}

async fn run_install(
    project_root: &std::path::Path,
    store_dir: PathBuf,
    frozen: bool,
    offline: bool,
    dry_run: bool,
    link_mode: CliLinkMode,
) -> Result<()> {
    let store = Store::open(store_dir)?;
    let report = ops::install(
        project_root,
        &store,
        InstallOptions { frozen, offline, dry_run, link_mode: link_mode.into() },
    )
    .await?;
    if report.dry_run {
        println!(
            "[dry-run] Would install {} package(s) ({} direct, {} .d.luau definition(s))",
            report.package_count, report.direct_count, report.definition_count
        );
    } else {
        println!(
            "Installed {} package(s) ({} direct, {} .d.luau definition(s))",
            report.package_count, report.direct_count, report.definition_count
        );
        if let Some(luaurc) = report.luaurc_updated {
            println!("Synced aliases -> {}", luaurc.display());
        }
    }
    Ok(())
}

fn run_lint(project_root: &std::path::Path, json: bool) -> Result<()> {
    let report = ops::lint(project_root)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.diagnostics.is_empty() {
        println!("OK: linted {} manifest(s) with 0 issues", report.manifests_checked);
    } else {
        for diag in &report.diagnostics {
            let sev = match diag.severity {
                woof_core::lint::LintSeverity::Error => "error",
                woof_core::lint::LintSeverity::Warning => "warning",
            };
            println!("{}: [{}] {}: {}", diag.file, diag.rule, sev, diag.message);
            if let Some(hint) = &diag.hint {
                println!("  hint: {hint}");
            }
        }
        println!(
            "Checked {} manifest(s): {} error(s), {} warning(s)",
            report.manifests_checked,
            report.error_count(),
            report.warning_count()
        );
    }
    if report.error_count() > 0 {
        anyhow::bail!("woof lint found {} error(s)", report.error_count());
    }
    Ok(())
}

fn run_sync(project_root: &std::path::Path, check_only: bool) -> Result<()> {
    let report = ops::sync(project_root, check_only)?;
    if report.mismatches.is_empty() {
        println!("OK: all workspace dependency versions are aligned");
        return Ok(());
    }
    for mismatch in &report.mismatches {
        println!("drift: {} -> {}", mismatch.repo, mismatch.target_tag);
        for entry in &mismatch.entries {
            println!(
                "  {} [{}].{} = {}",
                entry.file, entry.section, entry.alias, entry.current_tag
            );
        }
    }
    if check_only {
        anyhow::bail!(
            "found {} version mismatch(es) across workspace manifests (run `woof sync` to align)",
            report.mismatches.len()
        );
    }
    println!(
        "Synced {} mismatch(es) across {} file(s): {}",
        report.mismatches.len(),
        report.updated_files.len(),
        report.updated_files.join(", ")
    );
    Ok(())
}

fn run_store(command: StoreCommands, store_dir: PathBuf) -> Result<()> {
    match command {
        StoreCommands::Prune => {
            let store = Store::open(store_dir)?;
            let report = ops::store_prune(&store)?;
            println!(
                "Pruned {} blob(s), {} tree(s), {} stale ref(s) ({} bytes freed)",
                report.removed_blobs,
                report.removed_trees,
                report.removed_stale_refs,
                report.bytes_freed
            );
        }
        StoreCommands::Path => {
            println!("{}", store_dir.display());
        }
    }
    Ok(())
}
