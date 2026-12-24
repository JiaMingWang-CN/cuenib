use crate::contracts::Result;
use crate::host::sha256_hex;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Resolves the canonical project identifier from host-supplied workspace roots.
///
/// - Linked git worktrees and subdirectories of the same repository share one ID
///   based on the local git common directory.
/// - Independent clones and nested independent repositories get distinct IDs.
/// - Non-git directories are keyed by their canonical root path.
/// - Multiple distinct roots produce ambiguity (`Ok(None)` = global only) unless
///   `active_root` uniquely selects one root.
/// - Resolution errors never guess upward to a parent repository.
pub fn resolve_project(roots: &[PathBuf], active_root: Option<&Path>) -> Result<Option<String>> {
    if let Some(active) = active_root {
        return Ok(Some(project_id_for_root(active)?));
    }

    if roots.is_empty() {
        return Ok(None);
    }

    let mut unique = BTreeSet::new();
    for root in roots {
        if root.as_os_str().is_empty() {
            continue;
        }
        if let Ok(id) = project_id_for_root(root) {
            unique.insert(id);
        } else {
            // Do not guess upward on resolution errors; treat as ambiguous/isolated.
            return Ok(None);
        }
    }

    if unique.len() == 1 {
        Ok(unique.into_iter().next())
    } else {
        Ok(None)
    }
}

pub fn project_id_for_root(root: &Path) -> Result<String> {
    let canonical = canonicalize_path(root)?;
    let key_path = find_git_common_dir(&canonical).unwrap_or(canonical);
    let normalized = normalize_windows_key(&key_path);
    let digest = sha256_hex(normalized.as_bytes());
    Ok(format!("p-{}", &digest[..16]))
}

pub fn canonicalize_path(path: &Path) -> Result<PathBuf> {
    let canon = fs::canonicalize(path).map_err(|e| {
        crate::contracts::CuenibError::scope_denied(format!("cannot resolve root: {e}"))
    })?;
    Ok(strip_verbatim_prefix(&canon))
}

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

pub fn normalize_windows_key(path: &Path) -> String {
    let clean = strip_verbatim_prefix(path);
    clean
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn find_git_common_dir(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let dot_git = dir.join(".git");
        if let Ok(meta) = fs::symlink_metadata(&dot_git) {
            if meta.is_dir() {
                return resolve_common_dir(&dot_git);
            }
            if meta.is_file() {
                let text = fs::read_to_string(&dot_git).ok()?;
                let gitdir_raw = text
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("gitdir:"))?
                    .trim();
                let gitdir_path = PathBuf::from(gitdir_raw);
                let resolved_gitdir = if gitdir_path.is_absolute() {
                    gitdir_path
                } else {
                    dir.join(gitdir_path)
                };
                let canon_gitdir = fs::canonicalize(&resolved_gitdir).ok()?;
                return resolve_common_dir(&canon_gitdir);
            }
            // Reparse point or unexpected type for .git: do not guess upward.
            return None;
        }
        cur = dir.parent();
    }
    None
}

fn resolve_common_dir(git_dir: &Path) -> Option<PathBuf> {
    let commondir_file = git_dir.join("commondir");
    if commondir_file.is_file()
        && let Ok(text) = fs::read_to_string(&commondir_file)
    {
        let rel = text.trim();
        if !rel.is_empty() {
            let p = PathBuf::from(rel);
            let joined = if p.is_absolute() { p } else { git_dir.join(p) };
            if let Ok(canon) = fs::canonicalize(&joined) {
                return Some(strip_verbatim_prefix(&canon));
            }
            return None;
        }
    }
    fs::canonicalize(git_dir)
        .ok()
        .map(|p| strip_verbatim_prefix(&p))
}
