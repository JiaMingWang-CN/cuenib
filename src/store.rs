use crate::catalog::{
    MetaCache, MetaEntry, MetaLoadState, body_hash, contains_sensitive_content,
    format_memory_bytes, has_dangerous_control_markers, is_valid_memory_id,
    load_meta_cache_checked, parse_memory_bytes, read_state_key, save_meta_cache, scope_dir,
    summary_hash,
};
use crate::contracts::{
    Context, CuenibError, Entry, Forget, Removal, Restore, RestoreResult, Result, Write,
    WriteResult,
};
use crate::host::{
    ReadStamp, ensure_root_initialized, load_session_state, now_epoch_secs, random_hex,
    save_session_state, sha256_hex,
};
use crate::windows::{
    ScopeLock, exclusive_create_via_move, guarded_update_with_journal, open_guarded_delete,
    open_guarded_rw, read_instance, recover_orphaned_tx,
};
use std::fs;
use std::path::Path;

fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn validate_note(note: &crate::contracts::Note) -> Result<()> {
    if note.name.trim().is_empty()
        || note.description.trim().is_empty()
        || note.body.trim().is_empty()
    {
        return Err(CuenibError::invalid_input(
            "name, description, and body must all be non-empty",
        ));
    }
    if has_dangerous_control_markers(&note.name)
        || has_dangerous_control_markers(&note.description)
        || has_dangerous_control_markers(&note.body)
    {
        return Err(CuenibError::sensitive_content(
            "dangerous control or bidirectional marker detected",
        ));
    }
    if contains_sensitive_content(&note.name)
        || contains_sensitive_content(&note.description)
        || contains_sensitive_content(&note.body)
    {
        return Err(CuenibError::sensitive_content(
            "potential secret or credential detected in memory",
        ));
    }
    Ok(())
}

fn update_meta_entry(
    dir: &Path,
    remove_id: Option<&str>,
    id: &str,
    revision: &str,
    name: &str,
    desc: &str,
    body: &str,
) -> Option<String> {
    let mut cache = match load_meta_cache_checked(dir) {
        Ok(MetaLoadState::Loaded(c)) => c,
        Ok(MetaLoadState::Missing | MetaLoadState::Corrupt) => MetaCache::default(),
        Ok(MetaLoadState::Unreadable(reason)) => {
            return Some(format!(
                "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache could not be read ({reason})."
            ));
        }
        Err(err) => {
            return Some(format!(
                "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache check failed ({}).",
                err.message
            ));
        }
    };
    if let Some(old_id) = remove_id {
        cache.entries.remove(old_id);
    }
    cache.entries.insert(
        id.to_string(),
        MetaEntry {
            revision: revision.to_string(),
            summary_hash: summary_hash(name, desc),
            body_hash: body_hash(body),
        },
    );
    match save_meta_cache(dir, &cache) {
        Ok(()) => None,
        Err(err) => Some(format!(
            "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache was not updated ({}).",
            err.message
        )),
    }
}

#[derive(Clone, Copy)]
enum WriteAuthority<'a> {
    Session(&'a Context),
    Extractor {
        root: &'a Path,
        read_stamp: Option<&'a ReadStamp>,
    },
}

// Only flat, unordered fact lists are safe to compare independent of order.
// Preserve code, nested Markdown, numbered steps and case-sensitive identifiers.
fn fact_list(body: &str) -> Option<Vec<&str>> {
    let mut seen = std::collections::HashSet::new();
    let mut facts = Vec::new();
    for line in body.lines().map(str::trim_end).filter(|s| !s.is_empty()) {
        if !line.starts_with("- ") {
            return None;
        }
        if seen.insert(line) {
            facts.push(line);
        }
    }
    (!facts.is_empty()).then_some(facts)
}

fn same_extracted_body(existing: &str, proposed: &str) -> bool {
    if existing.lines().eq(proposed.lines()) {
        return true;
    }
    let (Some(mut old), Some(mut new)) = (fact_list(existing), fact_list(proposed)) else {
        return false;
    };
    old.sort_unstable();
    new.sort_unstable();
    old == new
}

pub(crate) fn write_for_extractor(
    root: &Path,
    project: Option<&str>,
    mut input: Write,
    read_stamp: Option<&ReadStamp>,
) -> Result<WriteResult> {
    if let Some(facts) = fact_list(&input.note.body) {
        input.note.body = facts.join("\n");
    }
    write_inner(
        WriteAuthority::Extractor { root, read_stamp },
        project,
        input,
        |_| {},
    )
}

pub fn write(ctx: &Context, input: Write) -> Result<WriteResult> {
    write_with_post_close_hook(ctx, input, |_| {})
}

pub fn write_with_post_close_hook<F>(
    ctx: &Context,
    input: Write,
    post_close_hook: F,
) -> Result<WriteResult>
where
    F: FnOnce(&Path),
{
    write_inner(
        WriteAuthority::Session(ctx),
        ctx.project.as_deref(),
        input,
        post_close_hook,
    )
}

fn write_inner(
    authority: WriteAuthority<'_>,
    project: Option<&str>,
    input: Write,
    post_close_hook: impl FnOnce(&Path),
) -> Result<WriteResult> {
    if !is_valid_memory_id(&input.id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    validate_note(&input.note)?;
    if !is_valid_memory_id(&input.note.name)
        || (input.expect_absent && (input.id != input.note.name || input.base.is_some()))
    {
        return Err(CuenibError::invalid_input(
            "name must be a valid filename stem and equal id on creation",
        ));
    }

    let session_root;
    let (root, ctx) = match authority {
        WriteAuthority::Session(ctx) => {
            session_root = ensure_root_initialized()?;
            (session_root.as_path(), Some(ctx))
        }
        WriteAuthority::Extractor { root, .. } => (root, None),
    };
    let dir = match (input.scope, project) {
        (crate::contracts::Scope::Project, Some(path)) if input.expect_absent => {
            let _ = crate::windows::ensure_dir_chain_safe(
                root,
                &["projects"],
                CuenibError::root_conflict,
            )?;
            crate::scope::project_dir(root, path, true)?
        }
        (crate::contracts::Scope::Global, _) if input.expect_absent => {
            crate::windows::ensure_dir_chain_safe(root, &["global"], CuenibError::root_conflict)?
        }
        _ => scope_dir(root, project, input.scope)?,
    };
    if !input.expect_absent && !dir.exists() {
        return Err(CuenibError::not_found("memory directory not found"));
    }
    let _lock = ScopeLock::acquire(&dir)?;
    if input.scope == crate::contracts::Scope::Project
        && let Some(path) = project
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }
    recover_orphaned_tx(&dir)?;
    crate::windows::verify_existing_file_safe(&dir, &dir.join(".meta.json"))?;

    let new_bytes =
        format_memory_bytes(&input.note.name, &input.note.description, &input.note.body)?;
    let target = dir.join(format!("{}.md", input.id));

    if input.expect_absent {
        // Exclusive creation mode
        let target_lower = input.id.to_ascii_lowercase();
        let norm_name = normalize_name(&input.note.name);
        let norm_desc = input.note.description.trim();
        let norm_body = input.note.body.trim_end();

        for entry in fs::read_dir(&dir).map_err(directory_scan_error)? {
            let path = entry.map_err(directory_scan_error)?.path();
            let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if fname.starts_with('.') || fname.contains(".tx-") || !path.is_file() {
                continue;
            }
            let Some(stem) = fname.strip_suffix(".md") else {
                continue;
            };
            if stem != input.id && stem.to_ascii_lowercase() == target_lower {
                if ctx.is_none() {
                    return Err(CuenibError::exists(format!(
                        "memory entry '{stem}' already exists in this scope"
                    )));
                }
                let rev_hint = if crate::catalog::verify_contained_file(&dir, &path).is_ok()
                    && let Ok(raw) = fs::read(&path)
                {
                    format!(" (current revision: {})", sha256_hex(&raw))
                } else {
                    String::new()
                };
                let scope_name = input.scope.as_str();
                return Err(CuenibError::exists(format!(
                    "memory entry '{stem}' already exists in this scope{rev_hint}. If updating this entry, call memory_read(scope='{scope_name}', id='{stem}') first, then retry memory_write with id='{stem}' and base=<returned revision> (omit expectAbsent). If this is a different topic, choose a distinct note.name and id."
                )));
            }
            if crate::catalog::verify_contained_file(&dir, &path).is_ok()
                && let Ok(existing_raw) = fs::read(&path)
                && let Ok((ex_name, ex_desc, ex_body)) = parse_memory_bytes(&existing_raw)
            {
                if ex_name != stem {
                    continue;
                }
                let ex_norm = normalize_name(&ex_name);
                let existing_rev = sha256_hex(&existing_raw);
                let identical = ex_norm == norm_name
                    && ex_desc.trim() == norm_desc
                    && ex_body.trim_end() == norm_body;
                if identical || (ctx.is_none() && same_extracted_body(&ex_body, norm_body)) {
                    return Ok(WriteResult {
                        scope: input.scope,
                        id: stem.to_string(),
                        previous_revision: None,
                        revision: existing_rev,
                        status: "unchanged".to_string(),
                        warnings: Vec::new(),
                    });
                }
                if ex_norm == norm_name {
                    if ctx.is_none() {
                        return Err(CuenibError::name_conflict(format!(
                            "an entry with the same normalized name already exists: id='{stem}'"
                        )));
                    }
                    let scope_name = input.scope.as_str();
                    return Err(CuenibError::name_conflict(format!(
                        "an entry with the same normalized name already exists: id='{stem}' (current revision: {existing_rev}). If updating this entry, call memory_read(scope='{scope_name}', id='{stem}') first, then retry memory_write with id='{stem}' and base='{existing_rev}' (omit expectAbsent). If this is a different topic, choose a distinct note.name and id."
                    )));
                }
            }
        }

        exclusive_create_via_move(&dir, &target, &new_bytes)?;
        let expected_rev = sha256_hex(&new_bytes);
        post_close_hook(&target);
        let (disk_bytes, instance) = read_instance(&target).map_err(|_| {
            CuenibError::verify_failed("failed to verify newly created memory file")
        })?;
        let actual_rev = sha256_hex(&disk_bytes);
        if actual_rev != expected_rev {
            return Err(CuenibError::verify_failed(if ctx.is_some() {
                "post-create verification mismatch; please re-read before retrying"
            } else {
                "post-create verification mismatch"
            }));
        }

        let mut warnings = Vec::new();
        if let Some(w) = update_meta_entry(
            &dir,
            None,
            &input.id,
            &actual_rev,
            &input.note.name,
            &input.note.description,
            &input.note.body,
        ) {
            warnings.push(w);
        }
        if let Some(ctx) = ctx {
            let mut session = load_session_state(root, &ctx.session);
            let key = read_state_key(project, input.scope, &input.id, false);
            session.last_read.insert(
                key,
                ReadStamp {
                    revision: actual_rev.clone(),
                    instance,
                },
            );
            session.project = ctx.project.clone();
            save_session_state(root, &ctx.session, &session);
        }

        return Ok(WriteResult {
            scope: input.scope,
            id: input.id,
            previous_revision: None,
            revision: actual_rev,
            status: "created".to_string(),
            warnings,
        });
    }

    // Update mode requires base matching BOTH session last_read and locked disk revision
    let scope_name = input.scope.as_str();
    let Some(base) = input.base.as_deref().filter(|s| !s.is_empty()) else {
        if ctx.is_none() {
            return Err(CuenibError::precondition_required(
                "missing base revision for extractor update",
            ));
        }
        return Err(CuenibError::precondition_required(format!(
            "Choose one memory_write mode. To create, set expectAbsent=true and id=note.name, omitting base. To update, call memory_read(scope='{scope_name}', id='{}') in this session, then retry with base=<returned revision>, omitting expectAbsent.",
            input.id
        )));
    };

    let read_key = read_state_key(project, input.scope, &input.id, false);
    let mut session = ctx.map(|ctx| load_session_state(root, &ctx.session));
    let stamp = match authority {
        WriteAuthority::Session(_) => match session
            .as_ref()
            .and_then(|state| state.last_read.get(&read_key))
        {
            None => {
                return Err(CuenibError::precondition_required(format!(
                    "must call memory_read(scope='{scope_name}', id='{}') in the current session before updating, then retry memory_write with base=<returned revision>.",
                    input.id
                )));
            }
            Some(stamp) if stamp.revision != base => {
                return Err(CuenibError::conflict(format!(
                    "base revision does not match the last version read in this session (last read revision: {}). Call memory_read(scope='{scope_name}', id='{}') to confirm the latest content, or retry with base='{}'.",
                    stamp.revision, input.id, stamp.revision
                )));
            }
            Some(stamp) => stamp,
        },
        WriteAuthority::Extractor { read_stamp, .. } => match read_stamp {
            None => {
                return Err(CuenibError::precondition_required(
                    "missing read proof for extractor update",
                ));
            }
            Some(stamp) if stamp.revision != base => {
                return Err(CuenibError::conflict(
                    "base revision does not match extractor read proof",
                ));
            }
            Some(stamp) => stamp,
        },
    };

    if !target.exists() {
        return Err(CuenibError::not_found("memory entry does not exist"));
    }

    let new_id = &input.note.name;
    let rename = input.id != *new_id;
    let guarded = if rename {
        crate::windows::open_guarded_rename(&dir, &target)?
    } else {
        open_guarded_rw(&dir, &target)?
    };
    let original_bytes = guarded.read_all()?;
    let disk_rev = sha256_hex(&original_bytes);
    let instance = guarded.instance()?;
    if disk_rev != base || stamp.instance != instance {
        if ctx.is_none() {
            return Err(CuenibError::conflict(
                "memory entry changed on disk since extractor read",
            ));
        }
        return Err(CuenibError::conflict(format!(
            "memory entry changed on disk since last read (current revision: {disk_rev}). Call memory_read(scope='{scope_name}', id='{}'), merge the latest content, then retry memory_write with base='{disk_rev}'.",
            input.id
        )));
    }

    // Check the guarded instance first, even for an apparent no-op.
    if ctx.is_none()
        && !rename
        && let Ok((_, _, body)) = parse_memory_bytes(&original_bytes)
        && same_extracted_body(&body, &input.note.body)
    {
        return Ok(WriteResult {
            scope: input.scope,
            id: input.id,
            previous_revision: None,
            revision: disk_rev,
            status: "unchanged".to_string(),
            warnings: Vec::new(),
        });
    }

    let target = dir.join(format!("{new_id}.md"));
    let new_rev = guarded_update_with_journal(
        &dir,
        &target,
        guarded,
        rename,
        &original_bytes,
        &new_bytes,
        post_close_hook,
    )?;

    let mut warnings = Vec::new();
    if let Some(w) = update_meta_entry(
        &dir,
        if rename {
            Some(input.id.as_str())
        } else {
            None
        },
        new_id,
        &new_rev,
        &input.note.name,
        &input.note.description,
        &input.note.body,
    ) {
        warnings.push(w);
    }
    if let (Some(ctx), Some(mut session)) = (ctx, session.take()) {
        if rename {
            session.last_read.remove(&read_key);
        }
        let key = read_state_key(project, input.scope, new_id, false);
        session.last_read.insert(
            key,
            ReadStamp {
                revision: new_rev.clone(),
                instance,
            },
        );
        session.project = ctx.project.clone();
        save_session_state(root, &ctx.session, &session);
    }

    Ok(WriteResult {
        scope: input.scope,
        id: input.note.name,
        previous_revision: Some(base.to_string()),
        revision: new_rev,
        status: "updated".to_string(),
        warnings,
    })
}

fn directory_scan_error(err: std::io::Error) -> CuenibError {
    CuenibError::io(format!("failed to enumerate memory directory: {err}"))
}

type TrashMetadata = serde_json::Map<String, serde_json::Value>;

fn load_trash_metadata(dir: &Path, path: &Path) -> Result<TrashMetadata> {
    match fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(TrashMetadata::new()),
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect trash metadata: {err}"
            )));
        }
    }
    let bytes = crate::windows::read_safe_file(dir, path)?;
    serde_json::from_slice(&bytes)
        .map_err(|err| CuenibError::corrupt_file(format!("trash metadata JSON is invalid: {err}")))
}

fn save_trash_metadata(dir: &Path, path: &Path, meta: &TrashMetadata) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|err| CuenibError::io(format!("failed to serialize trash metadata: {err}")))?;
    crate::windows::write_safe_replace(dir, path, &bytes)
}

fn remove_trash_metadata(dir: &Path, path: &Path, id: &str) -> Option<String> {
    let result = load_trash_metadata(dir, path).and_then(|mut meta| {
        if meta.remove(id).is_some() {
            save_trash_metadata(dir, path, &meta)?;
        }
        Ok(())
    });
    result.err().map(|err| format!(
        "META_NOT_SYNCED: memory change was committed; do not retry the operation. Trash metadata was not updated ({}).",
        err.message
    ))
}

fn remove_meta_entry(dir: &Path, id: &str) -> Option<String> {
    let mut cache = match load_meta_cache_checked(dir) {
        Ok(MetaLoadState::Loaded(c)) => c,
        Ok(MetaLoadState::Missing | MetaLoadState::Corrupt) => return None,
        Ok(MetaLoadState::Unreadable(reason)) => {
            return Some(format!(
                "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache could not be read ({reason})."
            ));
        }
        Err(err) => {
            return Some(format!(
                "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache check failed ({}).",
                err.message
            ));
        }
    };
    cache.entries.remove(id)?;
    match save_meta_cache(dir, &cache) {
        Ok(()) => None,
        Err(err) => Some(format!(
            "META_NOT_SYNCED: memory change was committed and verified; do not retry the operation. Meta cache was not updated ({}).",
            err.message
        )),
    }
}

pub(crate) fn forget_for_extractor(
    root: &Path,
    project: Option<&str>,
    scope: crate::contracts::Scope,
    id: &str,
    reason: &str,
    read_stamp: &ReadStamp,
) -> Result<Removal> {
    if !is_valid_memory_id(id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(CuenibError::invalid_input(
            "forget reason must be non-empty",
        ));
    }
    let dir = scope_dir(root, project, scope)?;
    if !dir.exists() {
        return Err(CuenibError::not_found("memory directory not found"));
    }
    let _lock = ScopeLock::acquire(&dir)?;
    if scope == crate::contracts::Scope::Project
        && let Some(path) = project
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }
    recover_orphaned_tx(&dir)?;
    crate::windows::verify_existing_file_safe(&dir, &dir.join(".meta.json"))?;

    let target = dir.join(format!("{id}.md"));
    if !target.exists() {
        return Err(CuenibError::not_found("memory entry not found"));
    }

    let guarded = open_guarded_delete(&dir, &target)?;
    let original_bytes = guarded.read_all()?;
    let disk_rev = sha256_hex(&original_bytes);
    if disk_rev != read_stamp.revision || read_stamp.instance != guarded.instance()? {
        return Err(CuenibError::conflict(
            "memory entry changed on disk since extractor read",
        ));
    }

    let trash_dir = dir.join(".trash");
    if crate::catalog::is_reparse_point(&trash_dir) {
        return Err(CuenibError::scope_denied("trash directory is a link"));
    }
    fs::create_dir_all(&trash_dir)
        .map_err(|_| CuenibError::io("failed to create scope trash directory"))?;
    let nonce = random_hex(16)?;
    let ts = now_epoch_secs();
    let trash_id = format!("{ts}-{nonce}");
    let trash_path = trash_dir.join(format!("{trash_id}.md"));

    let meta_path = trash_dir.join(".trash-meta.json");
    crate::windows::verify_existing_file_safe(&trash_dir, &meta_path)?;
    let mut meta = load_trash_metadata(&trash_dir, &meta_path)?;
    exclusive_create_via_move(&trash_dir, &trash_path, &original_bytes)?;
    if fs::read(&trash_path).ok().as_deref() != Some(&original_bytes) {
        return Err(CuenibError::verify_failed(
            "trash copy could not be verified; original preserved",
        ));
    }
    guarded.mark_delete()?;
    drop(guarded);

    let mut warnings = Vec::new();
    meta.insert(
        trash_id.clone(),
        serde_json::json!({
            "originalId": id,
            "reason": reason,
            "revision": disk_rev,
            "deletedAtEpochSecs": ts,
        }),
    );
    if let Err(err) = save_trash_metadata(&trash_dir, &meta_path, &meta) {
        warnings.push(format!(
            "META_NOT_SYNCED: memory was moved to trash; do not retry the operation. Trash metadata was not updated ({}).",
            err.message
        ));
    }
    if let Some(w) = remove_meta_entry(&dir, id) {
        warnings.push(w);
    }

    Ok(Removal {
        scope,
        id: id.to_string(),
        revision: disk_rev,
        permanent: false,
        trash_id: Some(trash_id),
        status: "trashed".to_string(),
        warnings,
    })
}

pub fn forget(ctx: &Context, input: Forget) -> Result<Removal> {
    if !is_valid_memory_id(&input.id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    if input.reason.trim().is_empty() {
        return Err(CuenibError::invalid_input(
            "forget reason must be non-empty",
        ));
    }
    let scope_name = input.scope.as_str();
    let trash_arg = if input.trash { ", trash=true" } else { "" };
    if input.base.trim().is_empty() {
        return Err(CuenibError::precondition_required(format!(
            "forgetting a memory requires reading it first and supplying base revision. Call memory_read(scope='{scope_name}', id='{}'{trash_arg}) first, then retry memory_forget with base=<returned revision>.",
            input.id
        )));
    }

    let root = ensure_root_initialized()?;
    let dir = scope_dir(&root, ctx.project.as_deref(), input.scope)?;
    if !dir.exists() {
        return Err(CuenibError::not_found("memory directory not found"));
    }
    let _lock = ScopeLock::acquire(&dir)?;
    if input.scope == crate::contracts::Scope::Project
        && let Some(path) = ctx.project.as_deref()
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }
    recover_orphaned_tx(&dir)?;
    crate::windows::verify_existing_file_safe(&dir, &dir.join(".meta.json"))?;

    let mut session = load_session_state(&root, &ctx.session);
    let read_key = read_state_key(ctx.project.as_deref(), input.scope, &input.id, input.trash);
    let stamp = match session.last_read.get(&read_key) {
        None => {
            return Err(CuenibError::precondition_required(format!(
                "must call memory_read(scope='{scope_name}', id='{}'{trash_arg}) in the current session before forgetting, then retry memory_forget with base=<returned revision>.",
                input.id
            )));
        }
        Some(stamp) if stamp.revision != input.base => {
            return Err(CuenibError::conflict(format!(
                "base revision does not match the last version read in this session (last read revision: {}). Call memory_read(scope='{scope_name}', id='{}'{trash_arg}) first, or retry with base='{}'.",
                stamp.revision, input.id, stamp.revision
            )));
        }
        Some(stamp) => stamp,
    };

    let target_dir = if input.trash {
        dir.join(".trash")
    } else {
        dir.clone()
    };
    let target = target_dir.join(format!("{}.md", input.id));
    if !target.exists() {
        return Err(CuenibError::not_found("memory entry not found"));
    }

    let guarded = open_guarded_delete(&target_dir, &target)?;
    let original_bytes = guarded.read_all()?;
    let disk_rev = sha256_hex(&original_bytes);
    if disk_rev != input.base || stamp.instance != guarded.instance()? {
        return Err(CuenibError::conflict(format!(
            "memory entry changed on disk since last read (current revision: {disk_rev}). Call memory_read(scope='{scope_name}', id='{}'{trash_arg}) first, then retry memory_forget with base='{disk_rev}'.",
            input.id
        )));
    }

    if input.permanent {
        let trash_meta_path = target_dir.join(".trash-meta.json");
        if input.trash {
            crate::windows::verify_existing_file_safe(&target_dir, &trash_meta_path)?;
        }
        // Invalidate in-flight or queued work while the caller holds SessionLock.
        crate::extractor::turn::rotate_generation_if_present(&root, &ctx.session)?;
        crate::extractor::queue::purge_stale_generation(&root, &ctx.session);
        guarded.mark_delete()?;
        drop(guarded);
        let warning = if input.trash {
            remove_trash_metadata(&target_dir, &trash_meta_path, &input.id)
        } else {
            remove_meta_entry(&dir, &input.id)
        };
        session.last_read.remove(&read_key);
        save_session_state(&root, &ctx.session, &session);
        return Ok(Removal {
            scope: input.scope,
            id: input.id,
            revision: disk_rev,
            permanent: true,
            trash_id: None,
            status: "purged".to_string(),
            warnings: warning.into_iter().collect(),
        });
    }

    if input.trash {
        return Err(CuenibError::invalid_input(
            "entry is already in trash; pass permanent=true only for explicit permanent purge",
        ));
    }

    let trash_dir = dir.join(".trash");
    if crate::catalog::is_reparse_point(&trash_dir) {
        return Err(CuenibError::scope_denied("trash directory is a link"));
    }
    fs::create_dir_all(&trash_dir)
        .map_err(|_| CuenibError::io("failed to create scope trash directory"))?;
    let nonce = random_hex(16)?;
    let ts = now_epoch_secs();
    let trash_id = format!("{ts}-{nonce}");
    let trash_path = trash_dir.join(format!("{trash_id}.md"));

    let meta_path = trash_dir.join(".trash-meta.json");
    crate::windows::verify_existing_file_safe(&trash_dir, &meta_path)?;
    let mut meta = load_trash_metadata(&trash_dir, &meta_path)?;
    crate::extractor::turn::rotate_generation_if_present(&root, &ctx.session)?;
    crate::extractor::queue::purge_stale_generation(&root, &ctx.session);
    // Write verified copy to trash first, then delete the active file on the held handle.
    exclusive_create_via_move(&trash_dir, &trash_path, &original_bytes)?;
    if fs::read(&trash_path).ok().as_deref() != Some(&original_bytes) {
        return Err(CuenibError::verify_failed(
            "trash copy could not be verified; original preserved",
        ));
    }
    guarded.mark_delete()?;
    drop(guarded);

    // The original ID is the name in the verified Markdown itself.
    let mut warnings = Vec::new();
    meta.insert(
        trash_id.clone(),
        serde_json::json!({
            "originalId": input.id,
            "reason": input.reason.trim(),
            "revision": disk_rev,
            "deletedAtEpochSecs": ts,
        }),
    );
    if let Err(err) = save_trash_metadata(&trash_dir, &meta_path, &meta) {
        warnings.push(format!(
            "META_NOT_SYNCED: memory was moved to trash; do not retry the operation. Trash metadata was not updated ({}).",
            err.message
        ));
    }

    if let Some(w) = remove_meta_entry(&dir, &input.id) {
        warnings.push(w);
    }
    session.last_read.remove(&read_key);
    save_session_state(&root, &ctx.session, &session);

    Ok(Removal {
        scope: input.scope,
        id: input.id,
        revision: disk_rev,
        permanent: false,
        trash_id: Some(trash_id),
        status: "trashed".to_string(),
        warnings,
    })
}

pub fn restore(ctx: &Context, input: Restore) -> Result<RestoreResult> {
    if !is_valid_memory_id(&input.id) {
        return Err(CuenibError::invalid_input("invalid trash id"));
    }
    if input.reason.trim().is_empty() {
        return Err(CuenibError::invalid_input(
            "restore reason must be non-empty",
        ));
    }
    let scope_name = input.scope.as_str();
    if input.base.trim().is_empty() {
        return Err(CuenibError::precondition_required(format!(
            "restoring a memory requires reading the trash entry first and supplying base revision. Call memory_read(scope='{scope_name}', id='{}', trash=true) first, then retry memory_restore with base=<returned revision>.",
            input.id
        )));
    }

    let root = ensure_root_initialized()?;
    let dir = scope_dir(&root, ctx.project.as_deref(), input.scope)?;
    if !dir.exists() {
        return Err(CuenibError::not_found("memory directory not found"));
    }
    let _lock = ScopeLock::acquire(&dir)?;
    if input.scope == crate::contracts::Scope::Project
        && let Some(path) = ctx.project.as_deref()
    {
        crate::scope::verify_project_dir(&dir, path)?;
    }
    recover_orphaned_tx(&dir)?;
    crate::windows::verify_existing_file_safe(&dir, &dir.join(".meta.json"))?;

    let mut session = load_session_state(&root, &ctx.session);
    let trash_read_key = read_state_key(ctx.project.as_deref(), input.scope, &input.id, true);
    let stamp = match session.last_read.get(&trash_read_key) {
        None => {
            return Err(CuenibError::precondition_required(format!(
                "must call memory_read(scope='{scope_name}', id='{}', trash=true) on this specific trash entry before restoring, then retry memory_restore with base=<returned revision>.",
                input.id
            )));
        }
        Some(stamp) if stamp.revision != input.base => {
            return Err(CuenibError::conflict(format!(
                "base revision does not match the last version read for this trash entry (last read revision: {}). Call memory_read(scope='{scope_name}', id='{}', trash=true) first, or retry with base='{}'.",
                stamp.revision, input.id, stamp.revision
            )));
        }
        Some(stamp) => stamp,
    };

    let trash_dir = dir.join(".trash");
    let trash_path = trash_dir.join(format!("{}.md", input.id));
    if !trash_path.exists() {
        return Err(CuenibError::not_found("trash entry not found"));
    }

    let guarded = open_guarded_delete(&trash_dir, &trash_path)?;
    let bytes = guarded.read_all()?;
    let disk_rev = sha256_hex(&bytes);
    if disk_rev != input.base || stamp.instance != guarded.instance()? {
        return Err(CuenibError::conflict(format!(
            "trash entry changed on disk since last read (current revision: {disk_rev}). Call memory_read(scope='{scope_name}', id='{}', trash=true) first, then retry memory_restore with base='{disk_rev}'.",
            input.id
        )));
    }

    let (name, description, body) = parse_memory_bytes(&bytes)?;
    let original_id = name.clone();
    if !is_valid_memory_id(&original_id) {
        return Err(CuenibError::invalid_input(
            "derived original memory id is invalid",
        ));
    }

    let active_target = dir.join(format!("{original_id}.md"));
    // Check case-insensitive existence before moving back
    let orig_lower = original_id.to_ascii_lowercase();
    for entry in fs::read_dir(&dir).map_err(directory_scan_error)? {
        let p = entry.map_err(directory_scan_error)?.path();
        if p.is_file()
            && let Some(stem) = p
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_suffix(".md"))
            && stem.to_ascii_lowercase() == orig_lower
        {
            return Err(CuenibError::exists(format!(
                "an active memory with id '{stem}' already exists; trash entry preserved"
            )));
        }
    }

    let trash_meta_path = trash_dir.join(".trash-meta.json");
    crate::windows::verify_existing_file_safe(&trash_dir, &trash_meta_path)?;
    exclusive_create_via_move(&dir, &active_target, &bytes)?;
    let (restored_bytes, instance) = read_instance(&active_target).map_err(|_| {
        CuenibError::verify_failed("failed to verify restored memory file; trash entry preserved")
    })?;
    if sha256_hex(&restored_bytes) != disk_rev {
        return Err(CuenibError::verify_failed(
            "restored file verification mismatch; trash entry preserved",
        ));
    }
    guarded.mark_delete()?;
    drop(guarded);

    let mut warnings: Vec<_> = remove_trash_metadata(&trash_dir, &trash_meta_path, &input.id)
        .into_iter()
        .collect();
    if let Some(w) = update_meta_entry(
        &dir,
        None,
        &original_id,
        &disk_rev,
        &name,
        &description,
        &body,
    ) {
        warnings.push(w);
    }
    session.last_read.remove(&trash_read_key);
    let active_key = read_state_key(ctx.project.as_deref(), input.scope, &original_id, false);
    session.last_read.insert(
        active_key,
        ReadStamp {
            revision: disk_rev.clone(),
            instance,
        },
    );
    save_session_state(&root, &ctx.session, &session);

    Ok(RestoreResult {
        entry: Entry {
            scope: input.scope,
            id: original_id,
            revision: disk_rev,
            name,
            description,
            summary_stale: false,
            needs_read: false,
            trash_id: None,
        },
        warnings,
    })
}

#[cfg(test)]
mod extraction_tests {
    use super::*;

    #[test]
    fn compare_only_literal_facts_in_flat_lists() {
        let old = "- A requires X.\r\n- B requires Y.";
        assert!(same_extracted_body(old, "- B requires Y.\n- A requires X."));
        for changed in [
            "- A requires X.\n- B requires y.",
            "- A requires X.\n- B requires Y unless offline.",
            "- A requires X.\n- B requires Y.\n- C requires Z.",
            "- A requires X.",
        ] {
            assert!(!same_extracted_body(old, changed));
        }
        for structured in [
            "1. run\n2. run",
            "- parent\n  - child\n- parent",
            "```\n- run\n- run\n```",
            "first\n- run\n- run",
        ] {
            assert!(fact_list(structured).is_none());
        }
    }
}
