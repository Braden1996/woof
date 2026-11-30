use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::hash::hash_directory_tree;
use crate::link::PACKAGES_DIR_NAME;
use crate::lockfile::{LockedPackage, Lockfile};

/// Check the generated wrapper graph, not just the canonical package payloads. In
/// link mode many edges share a physical wrapper; in copy mode each copy can drift.
pub(super) fn check_nested_layout(project_root: &Path, lock: &Lockfile, errors: &mut Vec<String>) {
    if !lock.packages.iter().any(LockedPackage::uses_nested_wrapper) {
        return;
    }
    let by_id: BTreeMap<_, _> = lock.packages.iter().map(|pkg| (pkg.id.as_str(), pkg)).collect();
    let mut checked_payloads = BTreeSet::new();
    let mut pending = Vec::new();
    for pkg in &lock.packages {
        let payload = project_root.join(pkg.effective_package_dir());
        if let Ok(canonical) = fs::canonicalize(&payload) {
            checked_payloads.insert((pkg.id.as_str(), canonical));
        }
        if pkg.uses_nested_wrapper()
            && let Some(wrapper) = payload.parent()
        {
            pending.push((pkg, wrapper.to_path_buf()));
        }
    }
    let mut checked_wrappers = BTreeSet::new();
    while let Some((pkg, path)) = pending.pop() {
        let Ok(wrapper) = fs::canonicalize(&path) else {
            continue; // The missing payload was already reported by the main check.
        };
        if !checked_wrappers.insert((pkg.id.as_str(), wrapper.clone())) {
            continue;
        }
        let Some(config) = read_config(&wrapper, errors) else { continue };

        // Old lockfiles without edge aliases use the child's package alias, as install does.
        let entries = if pkg.dependency_aliases.is_empty() {
            pkg.dependencies
                .iter()
                .filter_map(|id| by_id.get(id.as_str()).map(|child| (child.alias.as_str(), id.as_str())))
                .collect::<Vec<_>>()
        } else {
            pkg.dependency_aliases.iter().map(|(alias, id)| (alias.as_str(), id.as_str())).collect()
        };
        for (alias, id) in entries {
            let Some(&child) = by_id.get(id) else {
                errors.push(format!(
                    "generated alias '{alias}' in '{}' has no locked dependency '{id}'",
                    wrapper.display()
                ));
                continue;
            };
            let expected = child.nested_alias_target(alias);
            if config.get("aliases").and_then(|aliases| aliases.get(alias)).and_then(Value::as_str) != Some(&expected) {
                errors.push(format!("generated alias '{alias}' in '{}' must point to '{expected}'", wrapper.display()));
                continue;
            }

            let edge = wrapper.join(PACKAGES_DIR_NAME).join(alias);
            if !check_edge_payload(child, &edge, &wrapper.join(expected), &mut checked_payloads, errors) {
                continue;
            }
            if child.uses_nested_wrapper() {
                pending.push((child, edge));
            }
        }
    }
}

fn read_config(wrapper: &Path, errors: &mut Vec<String>) -> Option<Value> {
    let path = wrapper.join(".luaurc");
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str(&raw) {
            Ok(config) => Some(config),
            Err(err) => {
                errors.push(format!("invalid generated alias file '{}': {err}", path.display()));
                None
            }
        },
        Err(err) => {
            errors.push(format!("cannot read generated alias file '{}': {err}", path.display()));
            None
        }
    }
}

fn check_edge_payload<'a>(
    child: &'a LockedPackage,
    edge: &Path,
    target: &Path,
    checked: &mut BTreeSet<(&'a str, PathBuf)>,
    errors: &mut Vec<String>,
) -> bool {
    let payload = if child.uses_nested_wrapper() { edge.join("pkg") } else { edge.to_path_buf() };
    let Ok(payload) = fs::canonicalize(payload) else {
        errors.push(format!("nested dependency '{}' at '{}' is missing", child.id, edge.display()));
        return false;
    };
    if !fs::canonicalize(target).is_ok_and(|dir| dir.is_dir() && dir.starts_with(&payload)) {
        errors.push(format!("nested dependency '{}' has invalid alias target '{}'", child.id, target.display()));
        return false;
    }
    if !checked.insert((child.id.as_str(), payload.clone())) {
        return true;
    }
    match hash_directory_tree(&payload) {
        Ok(hash) if hash == child.tree_sha256 => (),
        Ok(hash) => errors.push(format!(
            "tree hash mismatch for nested dependency '{}' at '{}': expected {}, got {hash}",
            child.id,
            edge.display(),
            child.tree_sha256
        )),
        Err(err) => {
            errors.push(format!("failed to hash nested dependency '{}' at '{}': {err}", child.id, edge.display()));
        }
    }
    true
}
