use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::error::{Result, WoofError};

const READ_BUF_SIZE: usize = 64 * 1024;

/// Normalize and validate a 64-character hex SHA-256 digest.
pub fn normalize_sha256(input: &str) -> Result<String> {
    let trimmed = input.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(WoofError::InvalidHash(input.to_string()));
    }
    Ok(trimmed.to_ascii_lowercase())
}

/// Compute SHA-256 hex digest of an in-memory byte slice.
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Compute streaming SHA-256 hex digest of a file on disk.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = File::open(path).map_err(|e| WoofError::io(path, e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; READ_BUF_SIZE];
    loop {
        let n = file.read(&mut buf).map_err(|e| WoofError::io(path, e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Compute a deterministic, cross-platform canonical SHA-256 over a directory tree.
///
/// The tree hash commits to every regular file's normalized POSIX relative path,
/// byte length, and content SHA-256 in lexicographical order. Metadata files such
/// as `.git` directories and `luau_packages` directories inside local packages are
/// excluded so the digest reflects only package contents.
pub fn hash_directory_tree(root: &Path) -> Result<String> {
    let mut entries: Vec<(String, u64, String)> = Vec::new();

    for entry_res in WalkDir::new(root).follow_links(false) {
        let entry = entry_res.map_err(|e| {
            let p = e.path().unwrap_or(root).to_path_buf();
            WoofError::io(p, std::io::Error::other(e.to_string()))
        })?;

        let path = entry.path();
        if path == root {
            continue;
        }

        let rel = path
            .strip_prefix(root)
            .map_err(|e| WoofError::io(path, std::io::Error::other(e.to_string())))?;

        if should_ignore_rel_path(rel) {
            continue;
        }

        let file_type = entry.file_type();
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_file() {
            let rel_posix = to_posix_path(rel);
            let meta = entry
                .metadata()
                .map_err(|e| WoofError::io(path, std::io::Error::other(e.to_string())))?;
            let digest = sha256_file(path)?;
            entries.push((rel_posix, meta.len(), digest));
        }
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256::new();
    hasher.update(b"woof-tree-v1\n");
    for (rel_path, len, digest) in entries {
        hasher.update(b"F\0");
        hasher.update(rel_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(len.to_string().as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Parse a `SHA256SUMS` file (`<hex>  <filename>` or `<hex> *<filename>`).
pub fn parse_sha256sums(contents: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((digest_part, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let Ok(digest) = normalize_sha256(digest_part) else {
            continue;
        };
        let filename = rest
            .trim_start()
            .trim_start_matches('*')
            .trim_start_matches("./");
        if !filename.is_empty() {
            map.insert(filename.to_string(), digest);
        }
    }
    map
}

/// Convert a relative path to normalized forward-slash POSIX notation.
pub fn to_posix_path(path: &Path) -> String {
    path.components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn should_ignore_rel_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        let name = c.as_os_str();
        name == ".git" || name == "luau_packages" || name == ".woof-tree.json"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_sha256sums_formats() {
        let content = "\
            # comment line\n\
            9b56cb36a013c5abcd5805d4fe4e83791c3986e0c656609f2e4039d99062314a  TrueMyth.lua\n\
            65EA1196C1A3019E20403C54355230D08EBDE511790E38E1CEC149835AD26D68 *./luau-true-myth-0.1.0.zip\n\
        ";
        let map = parse_sha256sums(content);
        assert_eq!(
            map.get("TrueMyth.lua").map(String::as_str),
            Some("9b56cb36a013c5abcd5805d4fe4e83791c3986e0c656609f2e4039d99062314a")
        );
        assert_eq!(
            map.get("luau-true-myth-0.1.0.zip").map(String::as_str),
            Some("65ea1196c1a3019e20403c54355230d08ebde511790e38e1cec149835ad26d68")
        );
    }

    #[test]
    fn rejects_invalid_sha256() {
        assert!(normalize_sha256("not-a-hash").is_err());
        assert!(
            normalize_sha256("zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz")
                .is_err()
        );
    }
}
