use crate::contracts::{CuenibError, Entry, MemoryRef, Record, Result, Scope};
use crate::host::{ensure_root_initialized, load_session_state, save_session_state, sha256_hex};
use crate::scope::strip_verbatim_prefix;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct FrontMatter {
    name: String,
    description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaCache {
    #[serde(default)]
    pub entries: BTreeMap<String, MetaEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetaEntry {
    pub revision: String,
    pub summary_hash: String,
    pub body_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanDiagnostic {
    pub scope: Scope,
    pub file: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub entries: Vec<Entry>,
    pub diagnostics: Vec<ScanDiagnostic>,
}

pub fn read_state_key(project: Option<&str>, scope: Scope, id: &str, trash: bool) -> String {
    let base = match scope {
        Scope::Global => format!("global:{id}"),
        Scope::Project => format!("project:{}:{id}", project.unwrap_or("")),
    };
    if trash { format!("trash:{base}") } else { base }
}

pub fn scope_dir(root: &Path, ctx_project: Option<&str>, scope: Scope) -> Result<PathBuf> {
    match scope {
        Scope::Global => Ok(root.join("global")),
        Scope::Project => {
            let pid = ctx_project.ok_or_else(|| {
                CuenibError::scope_denied("no unambiguous project scope is active for this session")
            })?;
            crate::scope::project_dir(root, pid, false)
        }
    }
}

pub fn is_valid_memory_id(id: &str) -> bool {
    if id.is_empty()
        || id.len() > 120
        || id.trim() != id
        || id.contains(".tx-")
        || id.chars().any(char::is_control)
    {
        return false;
    }
    if id.starts_with('.') || id.ends_with('.') || id.ends_with(' ') {
        return false;
    }
    if id.contains('/')
        || id.contains('\\')
        || id.contains(':')
        || id.contains('*')
        || id.contains('?')
        || id.contains('"')
        || id.contains('<')
        || id.contains('>')
        || id.contains('|')
        || id.contains("..")
    {
        return false;
    }
    if id.chars().any(is_dangerous_char) {
        return false;
    }
    let stem = id.split('.').next().unwrap_or(id).to_ascii_uppercase();
    !matches!(
        stem.as_str(),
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

pub fn is_dangerous_char(c: char) -> bool {
    if c.is_control() && c != '\n' && c != '\r' && c != '\t' {
        return true;
    }
    matches!(
        c,
        '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}'
    )
}

pub fn has_dangerous_control_markers(text: &str) -> bool {
    text.chars().any(|c| {
        if c == '\n' || c == '\r' || c == '\t' {
            return false;
        }
        is_dangerous_char(c)
    })
}

pub fn contains_sensitive_content(text: &str) -> bool {
    let patterns = [
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "AKIA",
        "ghp_",
        "github_pat_",
        "sk-",
        "AIza",
    ];
    for p in patterns {
        if let Some(idx) = text.find(p) {
            if p.starts_with("-----BEGIN") {
                return true;
            }
            // Require token-like length to reduce false positives on ordinary prose.
            let rest = &text[idx + p.len()..];
            let token_len = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .count();
            if (p == "AKIA" && token_len >= 12) || (p != "AKIA" && token_len >= 16) {
                return true;
            }
        }
    }
    false
}

pub(crate) fn meta_is_reparse_point(meta: &fs::Metadata) -> bool {
    (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn probe_symlink_metadata(path: &Path) -> std::io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn collect_dir_paths<I>(entries: I) -> Result<Vec<PathBuf>>
where
    I: IntoIterator<Item = std::io::Result<PathBuf>>,
{
    let mut paths = Vec::new();
    for entry in entries {
        let path = entry.map_err(|err| {
            CuenibError::io(format!("failed to enumerate scope directory: {err}"))
        })?;
        paths.push(path);
    }
    paths.sort();
    Ok(paths)
}

pub fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| meta_is_reparse_point(&m))
        .unwrap_or(false)
}

pub fn verify_contained_file(dir: &Path, path: &Path) -> Result<()> {
    if is_reparse_point(dir) || is_reparse_point(path) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted inside memory directories",
        ));
    }
    let canon_dir = strip_verbatim_prefix(&fs::canonicalize(dir).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CuenibError::scope_denied("memory directory unavailable")
        } else {
            CuenibError::io(format!("failed to canonicalize memory directory: {err}"))
        }
    })?);
    let canon_file = strip_verbatim_prefix(&fs::canonicalize(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            CuenibError::not_found("memory file not found")
        } else {
            CuenibError::io(format!("failed to canonicalize memory file: {err}"))
        }
    })?);
    let dir_key = canon_dir.to_string_lossy().to_ascii_lowercase();
    let file_key = canon_file.to_string_lossy().to_ascii_lowercase();
    let sep = if dir_key.ends_with('\\') || dir_key.ends_with('/') {
        ""
    } else {
        "\\"
    };
    if !file_key.starts_with(&format!("{dir_key}{sep}")) {
        return Err(CuenibError::scope_denied(
            "memory file resolves outside its scope directory",
        ));
    }
    Ok(())
}

pub fn parse_memory_bytes(raw: &[u8]) -> Result<(String, String, String)> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| CuenibError::corrupt_file("memory file is not valid UTF-8"))?;
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);

    let after_open = text
        .strip_prefix("---\r\n")
        .or_else(|| text.strip_prefix("---\n"))
        .ok_or_else(|| CuenibError::corrupt_file("missing YAML frontmatter start"))?;

    let (yaml_part, body_part) = if let Some(pos) = after_open.find("\n---\r\n") {
        (&after_open[..pos], &after_open[pos + 6..])
    } else if let Some(pos) = after_open.find("\n---\n") {
        (&after_open[..pos], &after_open[pos + 5..])
    } else if let Some(pos) = after_open.find("\r\n---\r\n") {
        (&after_open[..pos], &after_open[pos + 7..])
    } else if let Some(pos) = after_open.find("\r\n---\n") {
        (&after_open[..pos], &after_open[pos + 6..])
    } else {
        return Err(CuenibError::corrupt_file("missing YAML frontmatter end"));
    };

    let fm: FrontMatter = serde_saphyr::from_str(yaml_part)
        .map_err(|_| CuenibError::corrupt_file("invalid YAML frontmatter"))?;

    let name = fm.name;
    let description = fm.description.trim().to_string();
    if name.is_empty() || description.is_empty() {
        return Err(CuenibError::corrupt_file(
            "frontmatter name and description must be non-empty",
        ));
    }
    if has_dangerous_control_markers(&name)
        || has_dangerous_control_markers(&description)
        || has_dangerous_control_markers(body_part)
    {
        return Err(CuenibError::sensitive_content(
            "dangerous control or bidirectional marker detected",
        ));
    }
    if contains_sensitive_content(&name)
        || contains_sensitive_content(&description)
        || contains_sensitive_content(body_part)
    {
        return Err(CuenibError::sensitive_content(
            "potential secret or credential detected in memory",
        ));
    }

    let body = body_part
        .trim_start_matches(['\r', '\n'])
        .trim_end()
        .to_string();
    Ok((name, description, body))
}

pub fn format_memory_bytes(name: &str, description: &str, body: &str) -> Result<Vec<u8>> {
    let fm = serde_json::json!({
        "name": name.trim(),
        "description": description.trim(),
    });
    let name_yaml = serde_json::to_string(fm["name"].as_str().unwrap_or(""))
        .map_err(|_| CuenibError::invalid_input("failed to encode name"))?;
    let desc_yaml = serde_json::to_string(fm["description"].as_str().unwrap_or(""))
        .map_err(|_| CuenibError::invalid_input("failed to encode description"))?;
    let body_trimmed = body.trim_end();
    let content =
        format!("---\nname: {name_yaml}\ndescription: {desc_yaml}\n---\n\n{body_trimmed}\n");
    Ok(content.into_bytes())
}

pub fn summary_hash(name: &str, description: &str) -> String {
    sha256_hex(format!("{}\n{}", name.trim(), description.trim()).as_bytes())
}

pub fn body_hash(body: &str) -> String {
    sha256_hex(body.trim_end().as_bytes())
}

pub(crate) enum MetaLoadState {
    Loaded(MetaCache),
    Missing,
    Corrupt,
    Unreadable(String),
}

pub(crate) fn load_meta_cache_checked(dir: &Path) -> Result<MetaLoadState> {
    let path = dir.join(".meta.json");
    if is_reparse_point(&path) {
        return Err(CuenibError::scope_denied(
            "meta cache cannot be a reparse point",
        ));
    }
    let meta = match fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MetaLoadState::Missing);
        }
        Err(err) => return Ok(MetaLoadState::Unreadable(err.to_string())),
    };
    if !meta.is_file() {
        return Err(CuenibError::unsafe_replace(
            "meta cache is not a regular file",
        ));
    }
    let bytes = match crate::windows::read_instance(&path) {
        Ok((b, _)) => b,
        Err(err) if err.code == "SCOPE_DENIED" || err.code == "UNSAFE_REPLACE" => return Err(err),
        Err(err) => return Ok(MetaLoadState::Unreadable(err.message)),
    };
    match serde_json::from_slice::<MetaCache>(&bytes) {
        Ok(cache) => Ok(MetaLoadState::Loaded(cache)),
        Err(_) => Ok(MetaLoadState::Corrupt),
    }
}

pub fn save_meta_cache(dir: &Path, cache: &MetaCache) -> Result<()> {
    let path = dir.join(".meta.json");
    let bytes = serde_json::to_vec_pretty(cache)
        .map_err(|_| CuenibError::io("failed to serialize meta cache"))?;
    crate::windows::write_safe_replace(dir, &path, &bytes)
}

/// Phase-2 cache maintenance executed AFTER releasing any shared lock.
/// Acquires at most one non-blocking exclusive lock, re-reads the latest cache
/// and candidate files on disk, and merges entries without overwriting concurrent updates.
pub(crate) fn merge_meta_cache(
    dir: &Path,
    candidate_ids: &[String],
    candidate_removals: &[String],
    rebuild_all: bool,
) -> Result<()> {
    let Some(_ex) = crate::windows::ScopeLock::try_exclusive(dir)? else {
        return Ok(());
    };
    let mut cache = match load_meta_cache_checked(dir)? {
        MetaLoadState::Loaded(c) => c,
        MetaLoadState::Missing | MetaLoadState::Corrupt => MetaCache::default(),
        MetaLoadState::Unreadable(_) => return Ok(()),
    };

    let mut dirty = false;
    let mut ids_to_check: Vec<String> = candidate_ids.to_vec();
    if rebuild_all {
        let rd = match fs::read_dir(dir) {
            Ok(rd) => rd,
            Err(_) => return Ok(()),
        };
        let Ok(paths) = collect_dir_paths(rd.map(|res| res.map(|e| e.path()))) else {
            return Ok(());
        };
        for p in paths {
            let fname = p.file_name().and_then(|n| n.to_str());
            let entry_meta = match probe_symlink_metadata(&p) {
                Ok(Some(meta)) => meta,
                Ok(None) => continue,
                Err(_) => {
                    if let Some(name) = fname
                        && !name.starts_with('.')
                        && !name.contains(".tx-")
                        && name.ends_with(".md")
                    {
                        return Ok(());
                    }
                    continue;
                }
            };
            if meta_is_reparse_point(&entry_meta) || !entry_meta.is_file() {
                continue;
            }
            if let Some(name) = fname
                && !name.starts_with('.')
                && !name.contains(".tx-")
                && let Some(stem) = name.strip_suffix(".md")
                && is_valid_memory_id(stem)
                && !ids_to_check.iter().any(|x| x == stem)
            {
                ids_to_check.push(stem.to_string());
            }
        }
    }

    for id in &ids_to_check {
        let path = dir.join(format!("{id}.md"));
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if cache.entries.remove(id).is_some() {
                    dirty = true;
                }
                continue;
            }
            Err(_) => continue,
            Ok(_) => {}
        }
        if verify_contained_file(dir, &path).is_err() {
            continue;
        }
        let Ok((raw, _)) = crate::windows::read_instance(&path) else {
            continue;
        };
        let Ok((name, description, body)) = parse_memory_bytes(&raw) else {
            continue;
        };
        if !is_valid_memory_id(&name) || name != *id {
            continue;
        }
        let rev = sha256_hex(&raw);
        let s_hash = summary_hash(&name, &description);
        let b_hash = body_hash(&body);
        let next = match cache.entries.get(id) {
            Some(prev) if prev.summary_hash == s_hash && prev.body_hash != b_hash => {
                // Preserve original baseline while summary is unchanged and body differs.
                prev.clone()
            }
            Some(prev)
                if prev.revision == rev
                    && prev.summary_hash == s_hash
                    && prev.body_hash == b_hash =>
            {
                continue;
            }
            _ => MetaEntry {
                revision: rev,
                summary_hash: s_hash,
                body_hash: b_hash,
            },
        };
        cache.entries.insert(id.clone(), next);
        dirty = true;
    }

    for id in candidate_removals {
        let path = dir.join(format!("{id}.md"));
        if matches!(
            fs::symlink_metadata(&path),
            Err(ref err) if err.kind() == std::io::ErrorKind::NotFound
        ) && cache.entries.remove(id).is_some()
        {
            dirty = true;
        }
    }

    if dirty || rebuild_all {
        save_meta_cache(dir, &cache)?;
    }
    Ok(())
}

pub fn scan(ctx: &crate::contracts::Context) -> Result<Vec<Entry>> {
    Ok(scan_with_diagnostics(ctx, false)?.entries)
}

pub fn scan_for_delivery(ctx: &crate::contracts::Context) -> Result<ScanResult> {
    scan_internal(ctx, false, true)
}

pub fn scan_with_diagnostics(ctx: &crate::contracts::Context, trash: bool) -> Result<ScanResult> {
    scan_internal(ctx, trash, false)
}

fn scan_internal(
    ctx: &crate::contracts::Context,
    trash: bool,
    for_delivery: bool,
) -> Result<ScanResult> {
    let root = ensure_root_initialized()?;
    let session = load_session_state(&root, &ctx.session);
    let mut entries = Vec::new();
    let mut diagnostics = Vec::new();

    let scopes: Vec<Scope> = if ctx.project.is_some() {
        vec![Scope::Global, Scope::Project]
    } else {
        vec![Scope::Global]
    };

    for scope in scopes {
        let dir = scope_dir(&root, ctx.project.as_deref(), scope)?;
        let Some(dir_meta) = probe_symlink_metadata(&dir)
            .map_err(|err| CuenibError::io(format!("failed to inspect scope directory: {err}")))?
        else {
            continue;
        };
        if !meta_is_reparse_point(&dir_meta) && !dir_meta.is_dir() {
            return Err(CuenibError::io("scope path is not a directory"));
        }
        let lock_opt = crate::windows::ScopeLock::shared(&dir)?;
        if scope == Scope::Project
            && let Some(path) = ctx.project.as_deref()
        {
            crate::scope::verify_project_dir(&dir, path)?;
        }
        let had_shared_lock = lock_opt.is_some();
        if !had_shared_lock {
            if for_delivery {
                return Err(CuenibError::io(
                    "scope is read-only without a lock file; cannot guarantee consistent catalog snapshot",
                ));
            }
            diagnostics.push(ScanDiagnostic {
                scope,
                file: ".lock".to_string(),
                code: "UNLOCKED_READ",
                message:
                    "directory is read-only without .lock; concurrent consistency is not guaranteed"
                        .to_string(),
            });
        }

        let target_dir = if trash {
            dir.join(".trash")
        } else {
            dir.clone()
        };
        let target_meta = match probe_symlink_metadata(&target_dir) {
            Ok(Some(meta)) => meta,
            Ok(None) => {
                drop(lock_opt);
                continue;
            }
            Err(err) => {
                drop(lock_opt);
                return Err(CuenibError::io(format!(
                    "failed to inspect target directory: {err}"
                )));
            }
        };
        if meta_is_reparse_point(&target_meta) {
            drop(lock_opt);
            if for_delivery {
                return Err(CuenibError::io(
                    "scope directory is a reparse point; cannot guarantee consistent catalog snapshot",
                ));
            }
            diagnostics.push(ScanDiagnostic {
                scope,
                file: target_dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string(),
                code: "SCOPE_DENIED",
                message: "scope directory is a reparse point and was skipped".to_string(),
            });
            continue;
        }
        if !target_meta.is_dir() {
            drop(lock_opt);
            return Err(CuenibError::io("target memory path is not a directory"));
        }

        let meta_state = if trash {
            MetaLoadState::Missing
        } else {
            load_meta_cache_checked(&dir)?
        };
        let loaded_meta = match &meta_state {
            MetaLoadState::Loaded(cache) => Some(cache),
            _ => None,
        };
        let mut seen_lower = HashSet::new();
        let mut seen_ids = HashSet::new();
        let mut errored_ids = HashSet::new();
        let mut candidate_ids = Vec::new();
        let mut scope_entry_count = 0usize;

        let read_dir = match fs::read_dir(&target_dir) {
            Ok(rd) => rd,
            Err(err) => {
                drop(lock_opt);
                if for_delivery {
                    return Err(CuenibError::io(format!(
                        "failed to read scope directory: {err}"
                    )));
                }
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: target_dir
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("")
                        .to_string(),
                    code: "IO_ERROR",
                    message: "failed to read scope directory".to_string(),
                });
                continue;
            }
        };

        let paths = match collect_dir_paths(read_dir.map(|res| res.map(|e| e.path()))) {
            Ok(p) => p,
            Err(err) => {
                drop(lock_opt);
                return Err(err);
            }
        };

        for path in paths {
            let file_name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n,
                None => continue,
            };
            if file_name.starts_with('.') {
                continue;
            }
            let entry_meta = match probe_symlink_metadata(&path) {
                Ok(Some(meta)) => meta,
                Ok(None) => continue,
                Err(err) => {
                    if let Some(stem) = file_name.strip_suffix(".md")
                        && !file_name.contains(".tx-")
                    {
                        if for_delivery {
                            drop(lock_opt);
                            return Err(CuenibError::io(format!(
                                "failed to inspect memory file '{file_name}' during catalog scan: {err}"
                            )));
                        }
                        errored_ids.insert(stem.to_string());
                        diagnostics.push(ScanDiagnostic {
                            scope,
                            file: file_name.to_string(),
                            code: "IO_ERROR",
                            message: format!("failed to inspect memory file: {err}"),
                        });
                    }
                    continue;
                }
            };
            if meta_is_reparse_point(&entry_meta) {
                if let Some(stem) = file_name.strip_suffix(".md") {
                    errored_ids.insert(stem.to_string());
                }
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "SCOPE_DENIED",
                    message: "reparse point skipped".to_string(),
                });
                continue;
            }
            if !entry_meta.is_file() {
                continue;
            }
            let Some(stem) = file_name.strip_suffix(".md") else {
                continue;
            };
            // Skip transient transaction artifacts.
            if file_name.contains(".tx-") {
                continue;
            }
            if let Err(err) = verify_contained_file(&target_dir, &path) {
                if for_delivery && err.code == "IO_ERROR" {
                    drop(lock_opt);
                    return Err(err);
                }
                errored_ids.insert(stem.to_string());
                let (code, message) = if err.code == "IO_ERROR" {
                    ("IO_ERROR", err.message)
                } else {
                    ("SCOPE_DENIED", "file escaped scope directory".to_string())
                };
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code,
                    message,
                });
                continue;
            }
            if !is_valid_memory_id(stem) {
                errored_ids.insert(stem.to_string());
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "INVALID_INPUT",
                    message: "invalid memory id filename".to_string(),
                });
                continue;
            }
            let lower = stem.to_ascii_lowercase();
            if !seen_lower.insert(lower) {
                errored_ids.insert(stem.to_string());
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "EXISTS",
                    message: "case-insensitive duplicate id skipped".to_string(),
                });
                continue;
            }

            let (raw, instance) = match crate::windows::read_instance(&path) {
                Ok(b) => b,
                Err(_) => {
                    if for_delivery {
                        drop(lock_opt);
                        return Err(CuenibError::io(format!(
                            "failed to read memory file '{file_name}' during catalog scan"
                        )));
                    }
                    errored_ids.insert(stem.to_string());
                    diagnostics.push(ScanDiagnostic {
                        scope,
                        file: file_name.to_string(),
                        code: "IO_ERROR",
                        message: "failed to read memory file".to_string(),
                    });
                    continue;
                }
            };
            let revision = sha256_hex(&raw);
            let (name, description, body) = match parse_memory_bytes(&raw) {
                Ok(v) => v,
                Err(err) => {
                    errored_ids.insert(stem.to_string());
                    diagnostics.push(ScanDiagnostic {
                        scope,
                        file: file_name.to_string(),
                        code: err.code,
                        message: err.message,
                    });
                    continue;
                }
            };

            if !is_valid_memory_id(&name) || (!trash && stem != name) {
                errored_ids.insert(stem.to_string());
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "INVALID_INPUT",
                    message: "memory name does not match its filename".into(),
                });
                continue;
            }
            let s_hash = summary_hash(&name, &description);
            let b_hash = body_hash(&body);
            let summary_stale = if trash {
                false
            } else if let Some(prev) = loaded_meta.and_then(|c| c.entries.get(stem)) {
                prev.summary_hash == s_hash && prev.body_hash != b_hash
            } else {
                false
            };

            let state_key = read_state_key(ctx.project.as_deref(), scope, stem, false);
            let needs_read = if trash {
                false
            } else {
                match session.last_read.get(&state_key) {
                    Some(stamp) => stamp.revision != revision || stamp.instance != instance,
                    None => false,
                }
            };

            if !trash {
                seen_ids.insert(stem.to_string());
                match loaded_meta {
                    Some(cache) => match cache.entries.get(stem) {
                        Some(prev) if prev.summary_hash == s_hash => {
                            // Exact hit or body-only edit: keep baseline untouched (zero write).
                        }
                        _ => candidate_ids.push(stem.to_string()),
                    },
                    None => candidate_ids.push(stem.to_string()),
                }
            }

            scope_entry_count += 1;
            entries.push(Entry {
                scope,
                id: stem.to_string(),
                revision,
                name,
                description,
                summary_stale,
                needs_read,
                trash_id: if trash { Some(stem.to_string()) } else { None },
            });
        }

        let mut candidate_removals = Vec::new();
        if !trash && let Some(cache) = loaded_meta {
            for cached_id in cache.entries.keys() {
                if !seen_ids.contains(cached_id) && !errored_ids.contains(cached_id) {
                    candidate_removals.push(cached_id.clone());
                }
            }
        }

        if !for_delivery && !trash {
            match &meta_state {
                MetaLoadState::Corrupt => {
                    diagnostics.push(ScanDiagnostic {
                        scope,
                        file: ".meta.json".to_string(),
                        code: "META_UNAVAILABLE",
                        message: "meta cache is corrupt; summaryStale could not be verified and baseline will be rebuilt".to_string(),
                    });
                }
                MetaLoadState::Unreadable(reason) => {
                    diagnostics.push(ScanDiagnostic {
                        scope,
                        file: ".meta.json".to_string(),
                        code: "META_UNAVAILABLE",
                        message: format!("meta cache is unreadable ({reason}); summaryStale could not be verified"),
                    });
                }
                MetaLoadState::Missing if scope_entry_count > 0 => {
                    diagnostics.push(ScanDiagnostic {
                        scope,
                        file: ".meta.json".to_string(),
                        code: "META_UNAVAILABLE",
                        message: "meta cache is missing; summaryStale could not be verified and baseline will be built".to_string(),
                    });
                }
                _ => {}
            }
        }

        // Always release the shared lock BEFORE attempting Phase-2 cache maintenance.
        drop(lock_opt);

        let rebuild_all = matches!(meta_state, MetaLoadState::Missing | MetaLoadState::Corrupt);
        let can_merge = !trash
            && had_shared_lock
            && !matches!(meta_state, MetaLoadState::Unreadable(_))
            && (!candidate_ids.is_empty() || !candidate_removals.is_empty());
        if can_merge {
            let _ = merge_meta_cache(&dir, &candidate_ids, &candidate_removals, rebuild_all);
        }
    }

    entries.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(ScanResult {
        entries,
        diagnostics,
    })
}

pub(crate) struct ExtractorCatalogEntry {
    pub entry: Entry,
    pub mtime_nanos: u128,
}

pub(crate) struct ExtractorReadResult {
    pub record: Record,
    pub stamp: crate::host::ReadStamp,
}

/// Scans active global and project (if provided) entries under shared `ScopeLock`
/// without reading or mutating `SessionState`. Captures NTFS mtime for budget ordering.
pub(crate) fn scan_for_extractor(
    root: &Path,
    project: Option<&str>,
) -> Result<Vec<ExtractorCatalogEntry>> {
    let mut entries = Vec::new();
    let scopes: Vec<Scope> = if project.is_some() {
        vec![Scope::Project, Scope::Global]
    } else {
        vec![Scope::Global]
    };

    for scope in scopes {
        let dir = scope_dir(root, project, scope)?;
        let Some(dir_meta) = probe_symlink_metadata(&dir)
            .map_err(|err| CuenibError::io(format!("failed to inspect scope directory: {err}")))?
        else {
            continue;
        };
        if meta_is_reparse_point(&dir_meta) {
            return Err(CuenibError::scope_denied(
                "scope directory is a reparse point",
            ));
        }
        if !dir_meta.is_dir() {
            return Err(CuenibError::io("scope path is not a directory"));
        }

        let lock_opt = crate::windows::ScopeLock::shared(&dir)?;
        if scope == Scope::Project
            && let Some(path) = project
        {
            crate::scope::verify_project_dir(&dir, path)?;
        }

        let loaded_meta = match load_meta_cache_checked(&dir)? {
            MetaLoadState::Loaded(c) => Some(c),
            _ => None,
        };
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(err) => {
                drop(lock_opt);
                return Err(CuenibError::io(format!(
                    "failed to read scope directory: {err}"
                )));
            }
        };
        let paths = match collect_dir_paths(rd.map(|res| res.map(|e| e.path()))) {
            Ok(p) => p,
            Err(err) => {
                drop(lock_opt);
                return Err(err);
            }
        };

        let mut seen_lower = HashSet::new();
        for path in paths {
            let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if file_name.starts_with('.') || file_name.contains(".tx-") {
                continue;
            }
            let Some(stem) = file_name.strip_suffix(".md") else {
                continue;
            };
            if !is_valid_memory_id(stem) {
                continue;
            }
            let Ok(Some(entry_meta)) = probe_symlink_metadata(&path) else {
                continue;
            };
            if meta_is_reparse_point(&entry_meta) || !entry_meta.is_file() {
                continue;
            }
            if verify_contained_file(&dir, &path).is_err() {
                continue;
            }
            if !seen_lower.insert(stem.to_ascii_lowercase()) {
                continue;
            }
            let mtime_nanos = entry_meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let Ok((raw, _)) = crate::windows::read_instance(&path) else {
                continue;
            };
            let revision = sha256_hex(&raw);
            let Ok((name, description, body)) = parse_memory_bytes(&raw) else {
                continue;
            };
            if !is_valid_memory_id(&name) || stem != name {
                continue;
            }
            let s_hash = summary_hash(&name, &description);
            let b_hash = body_hash(&body);
            let summary_stale = loaded_meta
                .as_ref()
                .and_then(|c| c.entries.get(stem))
                .is_some_and(|prev| prev.summary_hash == s_hash && prev.body_hash != b_hash);

            entries.push(ExtractorCatalogEntry {
                entry: Entry {
                    scope,
                    id: stem.to_string(),
                    revision,
                    name,
                    description,
                    summary_stale,
                    needs_read: false,
                    trash_id: None,
                },
                mtime_nanos,
            });
        }
        drop(lock_opt);
    }

    Ok(entries)
}

/// Reads an active memory entry under shared `ScopeLock` for the background extractor,
/// returning both the parsed record and an in-memory `ReadStamp` without touching `SessionState`.
pub(crate) fn read_for_extractor(
    root: &Path,
    project: Option<&str>,
    item: &MemoryRef,
) -> Result<ExtractorReadResult> {
    if !is_valid_memory_id(&item.id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    let dir = scope_dir(root, project, item.scope)?;
    if probe_symlink_metadata(&dir)
        .map_err(|err| CuenibError::io(format!("failed to inspect scope directory: {err}")))?
        .is_none()
    {
        return Err(CuenibError::not_found("memory entry not found"));
    }

    let lock_opt = crate::windows::ScopeLock::shared(&dir)?;
    if item.scope == Scope::Project
        && let Some(path) = project
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }

    let path = dir.join(format!("{}.md", item.id));
    match probe_symlink_metadata(&path) {
        Ok(Some(_)) => {}
        Ok(None) => {
            drop(lock_opt);
            return Err(CuenibError::not_found("memory entry not found"));
        }
        Err(err) => {
            drop(lock_opt);
            return Err(CuenibError::io(format!(
                "failed to inspect memory path: {err}"
            )));
        }
    }
    verify_contained_file(&dir, &path)?;

    let (raw, instance) = crate::windows::read_instance(&path)?;
    let revision = sha256_hex(&raw);
    let (name, description, body) = parse_memory_bytes(&raw)?;
    if !is_valid_memory_id(&name) || item.id != name {
        return Err(CuenibError::invalid_input(
            "memory name does not match its filename",
        ));
    }
    let s_hash = summary_hash(&name, &description);
    let b_hash = body_hash(&body);
    let summary_stale = match load_meta_cache_checked(&dir)? {
        MetaLoadState::Loaded(cache) => cache
            .entries
            .get(&item.id)
            .is_some_and(|prev| prev.summary_hash == s_hash && prev.body_hash != b_hash),
        _ => false,
    };

    drop(lock_opt);

    Ok(ExtractorReadResult {
        record: Record {
            entry: Entry {
                scope: item.scope,
                id: item.id.clone(),
                revision: revision.clone(),
                name,
                description,
                summary_stale,
                needs_read: false,
                trash_id: None,
            },
            body,
            warnings: Vec::new(),
        },
        stamp: crate::host::ReadStamp { revision, instance },
    })
}

pub fn read(ctx: &crate::contracts::Context, item: &MemoryRef) -> Result<Record> {
    read_inner(ctx, item, false)
}

pub fn read_inner(
    ctx: &crate::contracts::Context,
    item: &MemoryRef,
    trash: bool,
) -> Result<Record> {
    if !is_valid_memory_id(&item.id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    let root = ensure_root_initialized()?;
    let dir = scope_dir(&root, ctx.project.as_deref(), item.scope)?;
    if probe_symlink_metadata(&dir)
        .map_err(|err| CuenibError::io(format!("failed to inspect scope directory: {err}")))?
        .is_none()
    {
        if item.scope == Scope::Project {
            let session = load_session_state(&root, &ctx.session);
            if session.project.is_some() && session.project != ctx.project {
                return Err(CuenibError::scope_denied(
                    "workspace switched; reference to previous project memory is denied",
                ));
            }
        }
        return Err(CuenibError::not_found("memory entry not found"));
    }

    let lock_opt = crate::windows::ScopeLock::shared(&dir)?;
    if item.scope == Scope::Project
        && let Some(path) = ctx.project.as_deref()
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }

    let mut warnings = Vec::new();
    if lock_opt.is_none() {
        warnings.push(
            "UNLOCKED_READ: directory is read-only without .lock; concurrent consistency is not guaranteed".to_string(),
        );
    }

    let target_dir = if trash {
        dir.join(".trash")
    } else {
        dir.clone()
    };
    let path = target_dir.join(format!("{}.md", item.id));
    let target_missing = match probe_symlink_metadata(&target_dir) {
        Ok(Some(_)) => false,
        Ok(None) => true,
        Err(err) => {
            drop(lock_opt);
            return Err(CuenibError::io(format!(
                "failed to inspect memory path: {err}"
            )));
        }
    };
    let file_missing = if target_missing {
        true
    } else {
        match probe_symlink_metadata(&path) {
            Ok(Some(_)) => false,
            Ok(None) => true,
            Err(err) => {
                drop(lock_opt);
                return Err(CuenibError::io(format!(
                    "failed to inspect memory path: {err}"
                )));
            }
        }
    };
    if target_missing || file_missing {
        drop(lock_opt);
        if item.scope == Scope::Project {
            let session = load_session_state(&root, &ctx.session);
            if session.project.is_some() && session.project != ctx.project {
                return Err(CuenibError::scope_denied(
                    "workspace switched; reference to previous project memory is denied",
                ));
            }
        }
        return Err(CuenibError::not_found("memory entry not found"));
    }
    verify_contained_file(&target_dir, &path)?;

    let (raw, instance) = crate::windows::read_instance(&path)?;
    let revision = sha256_hex(&raw);
    let (name, description, body) = parse_memory_bytes(&raw)?;

    if !is_valid_memory_id(&name) || (!trash && item.id != name) {
        return Err(CuenibError::invalid_input(
            "memory name does not match its filename",
        ));
    }
    let s_hash = summary_hash(&name, &description);
    let b_hash = body_hash(&body);
    let summary_stale = if trash {
        false
    } else {
        match load_meta_cache_checked(&dir)? {
            MetaLoadState::Loaded(cache) => match cache.entries.get(&item.id) {
                Some(prev) => prev.summary_hash == s_hash && prev.body_hash != b_hash,
                None => {
                    warnings.push(
                        "META_UNAVAILABLE: meta baseline missing for entry; summaryStale could not be verified".to_string(),
                    );
                    false
                }
            },
            MetaLoadState::Missing => {
                warnings.push(
                    "META_UNAVAILABLE: meta cache is missing; summaryStale could not be verified"
                        .to_string(),
                );
                false
            }
            MetaLoadState::Corrupt => {
                warnings.push(
                    "META_UNAVAILABLE: meta cache is corrupt; summaryStale could not be verified"
                        .to_string(),
                );
                false
            }
            MetaLoadState::Unreadable(reason) => {
                warnings.push(format!(
                    "META_UNAVAILABLE: meta cache is unreadable ({reason}); summaryStale could not be verified"
                ));
                false
            }
        }
    };

    // Release ScopeLock before saving session state. Caller already holds SessionLock.
    drop(lock_opt);

    let mut session = load_session_state(&root, &ctx.session);
    let key = read_state_key(ctx.project.as_deref(), item.scope, &item.id, trash);
    session.last_read.insert(
        key,
        crate::host::ReadStamp {
            revision: revision.clone(),
            instance,
        },
    );
    session.project = ctx.project.clone();
    save_session_state(&root, &ctx.session, &session);

    Ok(Record {
        entry: Entry {
            scope: item.scope,
            id: item.id.clone(),
            revision,
            name,
            description,
            summary_stale,
            needs_read: false,
            trash_id: if trash { Some(item.id.clone()) } else { None },
        },
        body,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_meta_cache_interleaves_without_clobbering_or_resurrection() {
        let base = std::env::temp_dir()
            .join("cuenib-tests")
            .join(format!("meta-merge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let write_note = |id: &str, desc: &str, body: &str| {
            let bytes = format_memory_bytes(id, desc, body).unwrap();
            fs::write(base.join(format!("{id}.md")), &bytes).unwrap();
            (sha256_hex(&bytes), summary_hash(id, desc), body_hash(body))
        };

        let (r_keep, s_keep, b_keep) = write_note("keep", "摘要 keep", "正文 keep");
        let (r_del, s_del, b_del) = write_note("del", "摘要 del", "正文 del");
        let mut initial = MetaCache::default();
        initial.entries.insert(
            "keep".to_string(),
            MetaEntry {
                revision: r_keep,
                summary_hash: s_keep,
                body_hash: b_keep,
            },
        );
        initial.entries.insert(
            "del".to_string(),
            MetaEntry {
                revision: r_del,
                summary_hash: s_del,
                body_hash: b_del,
            },
        );
        save_meta_cache(&base, &initial).unwrap();

        // Simulate concurrent writer between Phase 1 scan and Phase 2 merge:
        // - deletes `del`
        // - creates `added` and records it in .meta.json
        // - modifies `keep` body only (external edit)
        fs::remove_file(base.join("del.md")).unwrap();
        let (r_add, s_add, b_add) = write_note("added", "摘要 added", "正文 added");
        let mut concurrent = initial.clone();
        concurrent.entries.remove("del");
        concurrent.entries.insert(
            "added".to_string(),
            MetaEntry {
                revision: r_add.clone(),
                summary_hash: s_add,
                body_hash: b_add,
            },
        );
        save_meta_cache(&base, &concurrent).unwrap();
        let _ = write_note("keep", "摘要 keep", "外部修改的正文");

        // Stale Phase 1 candidates try to merge `keep` and remove `del`.
        merge_meta_cache(&base, &["keep".to_string()], &["del".to_string()], false).unwrap();

        let MetaLoadState::Loaded(final_cache) = load_meta_cache_checked(&base).unwrap() else {
            panic!("expected loaded cache");
        };
        assert!(final_cache.entries.contains_key("added"), "new entry lost");
        assert_eq!(final_cache.entries["added"].revision, r_add);
        assert!(
            !final_cache.entries.contains_key("del"),
            "deleted entry resurrected"
        );
        // Body-only external edit preserved original baseline!
        assert_eq!(
            final_cache.entries["keep"].body_hash,
            body_hash("正文 keep")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn collect_dir_paths_rejects_mid_enumeration_io_error() {
        let entries = vec![
            Ok(PathBuf::from("b.md")),
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "access denied",
            )),
            Ok(PathBuf::from("a.md")),
        ];
        let err = collect_dir_paths(entries).expect_err("expected IO_ERROR");
        assert_eq!(err.code, "IO_ERROR");
    }

    #[test]
    fn probe_symlink_metadata_distinguishes_not_found_from_existing_and_errors() {
        let base = std::env::temp_dir()
            .join("cuenib-tests")
            .join(format!("probe-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let missing = base.join("missing.md");
        assert!(probe_symlink_metadata(&missing).unwrap().is_none());

        let present = base.join("present.md");
        fs::write(&present, "ok").unwrap();
        assert!(probe_symlink_metadata(&present).unwrap().is_some());

        let invalid = PathBuf::from(format!("{}\\bad\0name.md", base.display()));
        assert!(probe_symlink_metadata(&invalid).is_err());

        let _ = fs::remove_dir_all(&base);
    }
}
