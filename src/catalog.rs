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

pub fn is_reparse_point(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|m| (m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
        .unwrap_or(false)
}

pub fn verify_contained_file(dir: &Path, path: &Path) -> Result<()> {
    if is_reparse_point(dir) || is_reparse_point(path) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted inside memory directories",
        ));
    }
    let canon_dir = strip_verbatim_prefix(
        &fs::canonicalize(dir)
            .map_err(|_| CuenibError::scope_denied("memory directory unavailable"))?,
    );
    let canon_file = strip_verbatim_prefix(
        &fs::canonicalize(path).map_err(|_| CuenibError::not_found("memory file not found"))?,
    );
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

fn load_meta_cache(dir: &Path) -> MetaCache {
    let path = dir.join(".meta.json");
    if is_reparse_point(&path) {
        return MetaCache::default();
    }
    fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save_meta_cache(dir: &Path, cache: &MetaCache) {
    let path = dir.join(".meta.json");
    let Ok(bytes) = serde_json::to_vec_pretty(cache) else {
        return;
    };
    let tmp = dir.join(format!(".meta.tmp.{}", std::process::id()));
    if fs::write(&tmp, bytes).is_ok() {
        let _ = fs::rename(&tmp, &path);
        let _ = fs::remove_file(&tmp);
    }
}

pub fn scan(ctx: &crate::contracts::Context) -> Result<Vec<Entry>> {
    Ok(scan_with_diagnostics(ctx, false)?.entries)
}

pub fn scan_with_diagnostics(ctx: &crate::contracts::Context, trash: bool) -> Result<ScanResult> {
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
        let target_dir = if trash {
            dir.join(".trash")
        } else {
            dir.clone()
        };
        if !target_dir.exists() {
            continue;
        }
        if is_reparse_point(&target_dir) {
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

        let mut meta_cache = if trash {
            MetaCache::default()
        } else {
            load_meta_cache(&dir)
        };
        let mut seen_lower = HashSet::new();
        let mut next_meta = MetaCache::default();

        let Ok(read_dir) = fs::read_dir(&target_dir) else {
            continue;
        };

        let mut paths: Vec<PathBuf> = read_dir.flatten().map(|e| e.path()).collect();
        paths.sort();

        for path in paths {
            let file_name = match path.file_name().and_then(|n| n.to_str()) {
                Some(n) => n,
                None => continue,
            };
            if file_name.starts_with('.') {
                continue;
            }
            if is_reparse_point(&path) {
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "SCOPE_DENIED",
                    message: "reparse point skipped".to_string(),
                });
                continue;
            }
            if !path.is_file() {
                continue;
            }
            let Some(stem) = file_name.strip_suffix(".md") else {
                continue;
            };
            // Skip transient transaction artifacts.
            if file_name.contains(".tx-") {
                continue;
            }
            if verify_contained_file(&target_dir, &path).is_err() {
                diagnostics.push(ScanDiagnostic {
                    scope,
                    file: file_name.to_string(),
                    code: "SCOPE_DENIED",
                    message: "file escaped scope directory".to_string(),
                });
                continue;
            }
            if !is_valid_memory_id(stem) {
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
            } else if let Some(prev) = meta_cache.entries.get(stem) {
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
                let record_meta = match meta_cache.entries.get(stem) {
                    Some(prev) if prev.summary_hash == s_hash && prev.body_hash != b_hash => {
                        // Preserve original baseline so summaryStale stays true until summary updates
                        // or body reverts to baseline.
                        prev.clone()
                    }
                    _ => MetaEntry {
                        revision: revision.clone(),
                        summary_hash: s_hash,
                        body_hash: b_hash,
                    },
                };
                next_meta.entries.insert(stem.to_string(), record_meta);
            }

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

        if !trash && !next_meta.entries.is_empty() {
            // Only overwrite cache if something changed or cache was missing/corrupt.
            meta_cache.entries = next_meta.entries;
            save_meta_cache(&dir, &meta_cache);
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
    let target_dir = if trash {
        dir.join(".trash")
    } else {
        dir.clone()
    };
    let path = target_dir.join(format!("{}.md", item.id));
    if !target_dir.exists() || !path.exists() {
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
        let cache = load_meta_cache(&dir);
        cache
            .entries
            .get(&item.id)
            .is_some_and(|prev| prev.summary_hash == s_hash && prev.body_hash != b_hash)
    };

    // Record last read revision in session state (NO body stored).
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
    })
}
