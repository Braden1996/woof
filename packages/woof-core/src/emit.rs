use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{Result, WoofError};
use crate::hash::to_posix_path;
use crate::link::{MaterializedPackage, PACKAGES_DIR_NAME};
use crate::lockfile::Lockfile;
use crate::manifest::{LuaurcConfig, Manifest, PackageKind, TargetRuntime};

/// Machine-readable graph emitted inside `luau_packages/` for Sergeant, `luau-lsp`, and `darklua`.
pub const GRAPH_FILENAME: &str = ".woof-graph.json";

/// Schema version for `.woof-graph.json`.
pub const GRAPH_SCHEMA_VERSION: u32 = 1;

/// Machine-readable dependency and type-definition graph emitted by `woof install`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WoofGraph {
    pub schema_version: u32,
    pub root: GraphRoot,
    pub packages: Vec<GraphPackage>,
    pub aliases: BTreeMap<String, String>,
    pub definitions: Vec<String>,
    pub managed_aliases: Vec<String>,
}

/// Root package summary inside `.woof-graph.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphRoot {
    pub name: String,
    pub version: String,
    pub kind: PackageKind,
    pub target: TargetRuntime,
}

/// Single package entry inside `.woof-graph.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GraphPackage {
    pub id: String,
    pub alias: String,
    pub kind: PackageKind,
    pub target: TargetRuntime,
    pub direct: bool,
    pub dev: bool,
    pub package_dir: String,
    pub alias_target: String,
    pub entry: Option<String>,
    pub definitions: Vec<String>,
    pub tree_sha256: String,
    pub dependencies: Vec<String>,
}

/// Build the deterministic [`WoofGraph`] from materialized packages.
pub fn build_graph(manifest: &Manifest, materialized: &[MaterializedPackage]) -> WoofGraph {
    let root = match &manifest.package {
        Some(pkg) => {
            GraphRoot { name: pkg.name.clone(), version: pkg.version.clone(), kind: pkg.kind, target: pkg.target }
        }
        None => GraphRoot {
            name: "workspace".to_owned(),
            version: "0.0.0".to_owned(),
            kind: PackageKind::Library,
            target: TargetRuntime::Luau,
        },
    };

    let mut packages = Vec::with_capacity(materialized.len());
    let mut aliases = BTreeMap::new();
    let mut all_definitions = BTreeSet::new();

    for mat in materialized {
        let locked = &mat.resolved.locked;
        let entry = locked.entry.as_ref().map(|e| format!("{}/{}", mat.package_rel_dir, to_posix_path(Path::new(e))));

        let mut pkg_defs = Vec::new();
        for def in &locked.definitions {
            let def_path = format!("{}/{}", mat.package_rel_dir, to_posix_path(Path::new(def)));
            all_definitions.insert(def_path.clone());
            pkg_defs.push(def_path);
        }
        pkg_defs.sort();
        pkg_defs.dedup();

        // Expose direct non-type-only packages (and type packages with an explicit entry/subpath)
        // in `.luaurc` aliases.
        if locked.direct && (locked.kind != PackageKind::Types || locked.entry.is_some() || locked.subpath.is_some()) {
            aliases.insert(locked.alias.clone(), format!("./{}", mat.alias_rel_target));
        }

        packages.push(GraphPackage {
            id: locked.id.clone(),
            alias: locked.alias.clone(),
            kind: locked.kind,
            target: locked.target,
            direct: locked.direct,
            dev: locked.dev,
            package_dir: mat.package_rel_dir.clone(),
            alias_target: mat.alias_rel_target.clone(),
            entry,
            definitions: pkg_defs,
            tree_sha256: locked.tree_sha256.clone(),
            dependencies: locked.dependencies.clone(),
        });
    }

    packages.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.alias.cmp(&b.alias)));
    let managed_aliases: Vec<String> = aliases.keys().cloned().collect();

    WoofGraph {
        schema_version: GRAPH_SCHEMA_VERSION,
        root,
        packages,
        aliases,
        definitions: all_definitions.into_iter().collect(),
        managed_aliases,
    }
}

/// Read an existing `luau_packages/.woof-graph.json` if present.
pub fn read_existing_graph(project_root: &Path) -> Option<WoofGraph> {
    let path = graph_path(project_root);
    let raw = fs::read_to_string(&path).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Write `luau_packages/.woof-graph.json`.
pub fn write_graph(project_root: &Path, graph: &WoofGraph) -> Result<PathBuf> {
    let path = graph_path(project_root);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| WoofError::io(parent, e))?;
    }
    let mut rendered =
        serde_json::to_string_pretty(graph).map_err(|source| WoofError::Json { path: path.clone(), source })?;
    rendered.push('\n');
    fs::write(&path, rendered).map_err(|e| WoofError::io(&path, e))?;
    Ok(path)
}

/// Path to `luau_packages/.woof-graph.json`.
pub fn graph_path(project_root: &Path) -> PathBuf {
    project_root.join(PACKAGES_DIR_NAME).join(GRAPH_FILENAME)
}

/// Non-destructively merge `woof`-managed aliases into `.luaurc`.
///
/// Preserves every user-defined key (e.g. `languageMode`, `lint`, `globals`) and every
/// user-defined alias not present in `previously_managed`.
pub fn sync_luaurc(
    project_root: &Path,
    config: &LuaurcConfig,
    new_aliases: &BTreeMap<String, String>,
    previously_managed: &[String],
) -> Result<Option<PathBuf>> {
    prepare_luaurc(project_root, config, new_aliases, previously_managed)?.map(PreparedLuaurc::write).transpose()
}

#[derive(Debug)]
pub(crate) struct PreparedLuaurc {
    path: PathBuf,
    contents: String,
}

impl PreparedLuaurc {
    /// Check an existing destination without creating or truncating it.
    pub(crate) fn validate_write_access(&self) -> Result<()> {
        match fs::metadata(&self.path) {
            Ok(metadata) if metadata.is_file() => {
                fs::OpenOptions::new().write(true).open(&self.path).map_err(|e| WoofError::io(&self.path, e))?;
                Ok(())
            }
            Ok(_) => Err(WoofError::InvalidOperation(format!("'{}' is not a regular file", self.path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(WoofError::io(&self.path, e)),
        }
    }

    pub(crate) fn write(self) -> Result<PathBuf> {
        fs::write(&self.path, self.contents).map_err(|e| WoofError::io(&self.path, e))?;
        Ok(self.path)
    }
}

pub(crate) fn prepare_luaurc(
    project_root: &Path,
    config: &LuaurcConfig,
    new_aliases: &BTreeMap<String, String>,
    previously_managed: &[String],
) -> Result<Option<PreparedLuaurc>> {
    if !config.sync {
        return Ok(None);
    }

    let luaurc_path = resolve_luaurc_path(project_root, config);
    let new_aliases = luaurc_alias_targets(project_root, &luaurc_path, new_aliases)?;
    let mut root_obj = read_luaurc_object(&luaurc_path)?;

    // If `.luaurc` did not exist and there are no aliases to write, leave the repo clean.
    if !luaurc_path.is_file() && new_aliases.is_empty() {
        return Ok(None);
    }

    let aliases_val = root_obj.entry("aliases".to_owned()).or_insert_with(|| Value::Object(Map::new()));
    let aliases_map = aliases_val.as_object_mut().ok_or_else(|| {
        WoofError::InvalidOperation(format!("'{}' has a non-object `aliases` field", luaurc_path.display()))
    })?;

    // Remove previously woof-managed aliases that are no longer present.
    for old_alias in previously_managed {
        if !new_aliases.contains_key(old_alias) {
            aliases_map.remove(old_alias);
        }
    }

    // Insert or update current woof-managed aliases.
    for (alias, target) in new_aliases {
        aliases_map.insert(alias, Value::String(target));
    }

    let mut rendered = serde_json::to_string_pretty(&Value::Object(root_obj))
        .map_err(|source| WoofError::Json { path: luaurc_path.clone(), source })?;
    rendered.push('\n');
    Ok(Some(PreparedLuaurc { path: luaurc_path, contents: rendered }))
}

pub(crate) fn check_luaurc_aliases(
    project_root: &Path,
    config: &LuaurcConfig,
    lockfile: &Lockfile,
    errors: &mut Vec<String>,
) {
    if !config.sync {
        return;
    }
    let expected = lockfile.managed_aliases();
    if expected.is_empty() {
        return;
    }
    let path = resolve_luaurc_path(project_root, config);
    let expected = match luaurc_alias_targets(project_root, &path, &expected) {
        Ok(aliases) => aliases,
        Err(err) => {
            errors.push(err.to_string());
            return;
        }
    };
    let root = match read_luaurc_object(&path) {
        Ok(root) => root,
        Err(err) => {
            errors.push(err.to_string());
            return;
        }
    };
    let aliases = root.get("aliases").and_then(Value::as_object);
    for (alias, target) in &expected {
        if aliases.and_then(|map| map.get(alias)).and_then(Value::as_str) != Some(target.as_str()) {
            errors.push(format!(
                "woof-managed alias '{alias}' in '{}' must point to '{target}' (run `woof install --frozen`)",
                path.display()
            ));
        }
    }
}

/// Remove `woof`-managed aliases from `.luaurc` during `woof clean` / `woof nuke`.
pub fn prune_luaurc_managed_aliases(
    project_root: &Path,
    config: &LuaurcConfig,
    managed_aliases: &[String],
) -> Result<()> {
    if !config.sync || managed_aliases.is_empty() {
        return Ok(());
    }
    let luaurc_path = resolve_luaurc_path(project_root, config);
    if !luaurc_path.is_file() {
        return Ok(());
    }

    let mut root_obj = read_luaurc_object(&luaurc_path)?;
    if let Some(aliases_map) = root_obj.get_mut("aliases").and_then(Value::as_object_mut) {
        for alias in managed_aliases {
            aliases_map.remove(alias);
        }
    }

    let mut rendered = serde_json::to_string_pretty(&Value::Object(root_obj))
        .map_err(|source| WoofError::Json { path: luaurc_path.clone(), source })?;
    rendered.push('\n');
    fs::write(&luaurc_path, rendered).map_err(|e| WoofError::io(&luaurc_path, e))?;
    Ok(())
}

fn absolute_lexical(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).map_err(|e| WoofError::io(path, e))?;
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => normalized.push(component.as_os_str()),
        }
    }
    Ok(normalized)
}

// Lockfile and graph aliases are project-relative; Luau aliases are config-relative.
fn luaurc_alias_targets(
    project_root: &Path,
    luaurc_path: &Path,
    aliases: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    if aliases.is_empty() {
        return Ok(BTreeMap::new());
    }
    let root = absolute_lexical(project_root)?;
    let parent = absolute_lexical(luaurc_path.parent().unwrap_or(project_root))?;
    let root_parts: Vec<_> = root.components().collect();
    let parent_parts: Vec<_> = parent.components().collect();
    let common = root_parts.iter().zip(&parent_parts).take_while(|(left, right)| left == right).count();

    // When Windows drive prefixes differ, there is no relative path: Luau also accepts absolute aliases.
    let mut base = if common == 0 { root.clone() } else { PathBuf::new() };
    if common > 0 {
        for _ in &parent_parts[common..] {
            base.push("..");
        }
        for component in &root_parts[common..] {
            base.push(component.as_os_str());
        }
    }
    Ok(aliases
        .iter()
        .map(|(alias, target)| {
            let path = if base.as_os_str().is_empty() {
                target.clone()
            } else {
                let target = base.join(target.strip_prefix("./").unwrap_or(target));
                let rendered = target.to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
                if target.is_absolute() || rendered.starts_with("../") { rendered } else { format!("./{rendered}") }
            };
            (alias.clone(), path)
        })
        .collect())
}

fn resolve_luaurc_path(project_root: &Path, config: &LuaurcConfig) -> PathBuf {
    match &config.path {
        Some(custom) => project_root.join(custom),
        None => project_root.join(".luaurc"),
    }
}

fn read_luaurc_object(path: &Path) -> Result<Map<String, Value>> {
    if !path.is_file() {
        return Ok(Map::new());
    }
    let raw = fs::read_to_string(path).map_err(|e| WoofError::io(path, e))?;
    let val: Value =
        serde_json::from_str(&raw).map_err(|source| WoofError::Json { path: path.to_path_buf(), source })?;
    let Value::Object(map) = val else {
        return Err(WoofError::InvalidOperation(format!(
            "'{}' must contain a JSON object at the top level",
            path.display()
        )));
    };
    Ok(map)
}
