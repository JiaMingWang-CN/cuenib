use crate::catalog::is_reparse_point;
use crate::contracts::{CuenibError, ROOT_VERSION, Result};
use crate::host::{random_hex, sha256_hex};
use crate::windows::{ScopeLock, exclusive_create_via_move, move_exclusive};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Keep the canonical host root inside the binding. Never join this absolute path
/// directly onto the memory root.
pub fn resolve_project(roots: &[PathBuf], active_root: Option<&Path>) -> Result<Option<String>> {
    if roots.is_empty() {
        return active_root.map(project_id_for_root).transpose();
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

    if let Some(active) = active_root {
        let id = project_id_for_root(active)?;
        return Ok(unique.take(&id));
    }
    if unique.len() == 1 {
        Ok(unique.into_iter().next())
    } else {
        Ok(None)
    }
}

pub fn project_id_for_root(root: &Path) -> Result<String> {
    if !root.is_absolute() || !root.is_dir() {
        return Err(CuenibError::scope_denied(
            "workspace must be an absolute directory",
        ));
    }
    let path = canonicalize_path(root)?;
    path.into_os_string()
        .into_string()
        .map_err(|_| CuenibError::scope_denied("invalid workspace encoding"))
}

pub fn canonicalize_path(path: &Path) -> Result<PathBuf> {
    let canon = fs::canonicalize(path).map_err(|e| {
        crate::contracts::CuenibError::scope_denied(format!("cannot resolve root: {e}"))
    })?;
    if canon.to_str().is_none() {
        return Err(CuenibError::scope_denied("invalid workspace encoding"));
    }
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

// Escape literal lookalikes before replacing Windows separators. Split only
// between whole escape sequences or Unicode scalars when reserving hash space.
fn folder_name(path: &str, limit: usize) -> Result<String> {
    let mut encoded = String::new();
    let mut units = 0;
    let mut cut = 0;
    for ch in path.chars() {
        let mut buf = [0; 4];
        let token = match ch {
            '%' => "%25",
            '：' => "%EF%BC%9A",
            '＼' => "%EF%BC%BC",
            ':' => "：",
            '\\' => "＼",
            _ => ch.encode_utf8(&mut buf),
        };
        units += token.encode_utf16().count();
        encoded.push_str(token);
        if units + 65 <= limit {
            cut = encoded.len();
        }
        if units > limit {
            if cut == 0 {
                return Err(CuenibError::scope_denied("workspace storage path too long"));
            }
            encoded.truncate(cut);
            encoded.push('~');
            encoded.push_str(&sha256_hex(path.as_bytes()));
            break;
        }
    }
    Ok(encoded)
}

pub(crate) fn verify_project_dir(dir: &Path, path: &str) -> Result<()> {
    let marker = dir.join(".workspace.json");
    let expected = serde_json::json!({"version": ROOT_VERSION, "path": path});
    if is_reparse_point(dir) || is_reparse_point(&marker) {
        return Err(CuenibError::scope_denied(
            "workspace links are not permitted",
        ));
    }
    if dir.exists()
        && crate::windows::read_safe_file(dir, &marker)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
            .as_ref()
            != Some(&expected)
    {
        return Err(CuenibError::scope_denied(
            "workspace identity missing or mismatched",
        ));
    }
    Ok(())
}

pub(crate) fn project_dir(root: &Path, path: &str, create: bool) -> Result<PathBuf> {
    let projects = root.join("projects");
    if !Path::new(path).is_absolute() || path.contains('/') || is_reparse_point(&projects) {
        return Err(CuenibError::scope_denied("invalid project root"));
    }
    // Keep room for the extended path prefix, journals and the longest valid note.
    let limit = 255.min(32767usize.saturating_sub(projects.as_os_str().len() + 512));
    let dir = projects.join(folder_name(path, limit)?);
    let expected = serde_json::json!({"version": ROOT_VERSION, "path": path});
    if create && !dir.exists() {
        let _lock = ScopeLock::acquire(&projects)?;
        if !dir.exists() {
            // Publish the folder and its marker together so an overlapping read
            // never observes an unverified, half-initialized workspace.
            let staging = projects.join(format!(".new-{}", random_hex(16)?));
            fs::create_dir(&staging)
                .map_err(|_| CuenibError::io("cannot create workspace directory"))?;
            let staged_marker = staging.join(".workspace.json");
            let write_res = exclusive_create_via_move(
                &staging,
                &staged_marker,
                expected.to_string().as_bytes(),
            );
            if let Err(err) = write_res {
                let _ = fs::remove_file(&staged_marker);
                let _ = fs::remove_dir(&staging);
                return Err(err);
            }
            if let Err(err) = move_exclusive(&staging, &dir) {
                let _ = fs::remove_file(&staged_marker);
                let _ = fs::remove_dir(&staging);
                if err.code != "EXISTS" {
                    return Err(err);
                }
            }
        }
    }
    verify_project_dir(&dir, path)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folder_budget_counts_utf16_and_keeps_escape_sequences_intact() {
        assert_eq!(
            folder_name(r"C:\Programs\agy-memory", 255).unwrap(),
            "C：＼Programs＼agy-memory"
        );
        let fit = format!("{}🦀", "x".repeat(253));
        assert_eq!(folder_name(&fit, 255).unwrap(), fit);
        let long = format!("{}：{}", "a".repeat(189), "b".repeat(70));
        let short = folder_name(&long, 255).unwrap();
        assert_eq!(short.split_once('~').unwrap().0, "a".repeat(189));
        assert_ne!(short, folder_name(&(long + "c"), 255).unwrap());
    }
}
