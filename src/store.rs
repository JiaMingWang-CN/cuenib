use crate::catalog::{
    MetaCache, MetaEntry, body_hash, contains_sensitive_content, format_memory_bytes,
    has_dangerous_control_markers, is_valid_memory_id, parse_memory_bytes, read_state_key,
    save_meta_cache, scope_dir, summary_hash,
};
use crate::contracts::{Context, CuenibError, Result, Write, WriteResult};
use crate::host::{ensure_root_initialized, load_session_state, save_session_state, sha256_hex};
use crate::windows::{
    ScopeLock, exclusive_create_via_move, guarded_update_with_journal, open_guarded_rw,
    recover_orphaned_tx,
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

fn update_meta_entry(dir: &Path, id: &str, revision: &str, name: &str, desc: &str, body: &str) {
    let meta_path = dir.join(".meta.json");
    let mut cache: MetaCache = fs::read(&meta_path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    cache.entries.insert(
        id.to_string(),
        MetaEntry {
            revision: revision.to_string(),
            summary_hash: summary_hash(name, desc),
            body_hash: body_hash(body),
        },
    );
    save_meta_cache(dir, &cache);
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
    if !is_valid_memory_id(&input.id) {
        return Err(CuenibError::invalid_input("invalid memory id"));
    }
    validate_note(&input.note)?;

    let root = ensure_root_initialized()?;
    let dir = scope_dir(&root, ctx.project.as_deref(), input.scope)?;
    let _lock = ScopeLock::acquire(&dir)?;
    let _ = recover_orphaned_tx(&dir);

    let new_bytes =
        format_memory_bytes(&input.note.name, &input.note.description, &input.note.body)?;
    let target = dir.join(format!("{}.md", input.id));

    if input.expect_absent && input.base.is_none() {
        // Exclusive creation mode
        let target_lower = input.id.to_ascii_lowercase();
        let norm_name = normalize_name(&input.note.name);
        let norm_desc = input.note.description.trim();
        let norm_body = input.note.body.trim_end();

        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if fname.starts_with('.') || fname.contains(".tx-") || !path.is_file() {
                    continue;
                }
                let Some(stem) = fname.strip_suffix(".md") else {
                    continue;
                };
                if stem.to_ascii_lowercase() == target_lower {
                    return Err(CuenibError::exists(format!(
                        "memory entry '{stem}' already exists in this scope"
                    )));
                }
                if let Ok(existing_raw) = fs::read(&path)
                    && let Ok((ex_name, ex_desc, ex_body)) = parse_memory_bytes(&existing_raw)
                {
                    let ex_norm = normalize_name(&ex_name);
                    if ex_norm == norm_name
                        && ex_desc.trim() == norm_desc
                        && ex_body.trim_end() == norm_body
                    {
                        let existing_rev = sha256_hex(&existing_raw);
                        return Ok(WriteResult {
                            scope: input.scope,
                            id: stem.to_string(),
                            previous_revision: None,
                            revision: existing_rev,
                            status: "unchanged".to_string(),
                        });
                    }
                    if ex_norm == norm_name {
                        return Err(CuenibError::name_conflict(format!(
                            "an entry with the same normalized name already exists: '{stem}'"
                        )));
                    }
                }
            }
        }

        exclusive_create_via_move(&dir, &target, &new_bytes)?;
        let expected_rev = sha256_hex(&new_bytes);
        post_close_hook(&target);
        let disk_bytes = fs::read(&target).map_err(|_| {
            CuenibError::verify_failed("failed to verify newly created memory file")
        })?;
        let actual_rev = sha256_hex(&disk_bytes);
        if actual_rev != expected_rev {
            return Err(CuenibError::verify_failed(
                "post-create verification mismatch; please re-read before retrying",
            ));
        }

        update_meta_entry(
            &dir,
            &input.id,
            &actual_rev,
            &input.note.name,
            &input.note.description,
            &input.note.body,
        );
        let mut session = load_session_state(&root, &ctx.session);
        let key = read_state_key(ctx.project.as_deref(), input.scope, &input.id, false);
        session.last_read.insert(key, actual_rev.clone());
        session.project = ctx.project.clone();
        save_session_state(&root, &ctx.session, &session);

        return Ok(WriteResult {
            scope: input.scope,
            id: input.id,
            previous_revision: None,
            revision: actual_rev,
            status: "created".to_string(),
        });
    }

    // Update mode requires base matching BOTH session last_read and locked disk revision
    let Some(base) = input.base.as_deref().filter(|s| !s.is_empty()) else {
        return Err(CuenibError::precondition_required(
            "updating an existing memory requires reading it first and supplying base revision",
        ));
    };

    let mut session = load_session_state(&root, &ctx.session);
    let read_key = read_state_key(ctx.project.as_deref(), input.scope, &input.id, false);
    match session.last_read.get(&read_key) {
        None => {
            return Err(CuenibError::precondition_required(
                "must call memory_read on this entry in the current session before updating",
            ));
        }
        Some(read_rev) if read_rev != base => {
            return Err(CuenibError::conflict(
                "base revision does not match the last version read in this session",
            ));
        }
        Some(_) => {}
    }

    if !target.exists() {
        return Err(CuenibError::not_found("memory entry does not exist"));
    }

    let guarded = open_guarded_rw(&dir, &target)?;
    let original_bytes = guarded.read_all()?;
    let disk_rev = sha256_hex(&original_bytes);
    if disk_rev != base {
        return Err(CuenibError::conflict(
            "memory entry changed on disk since last read; re-read and merge before retrying",
        ));
    }

    let new_rev = guarded_update_with_journal(
        &dir,
        &target,
        guarded,
        &original_bytes,
        &new_bytes,
        post_close_hook,
    )?;

    update_meta_entry(
        &dir,
        &input.id,
        &new_rev,
        &input.note.name,
        &input.note.description,
        &input.note.body,
    );
    session.last_read.insert(read_key, new_rev.clone());
    session.project = ctx.project.clone();
    save_session_state(&root, &ctx.session, &session);

    Ok(WriteResult {
        scope: input.scope,
        id: input.id,
        previous_revision: Some(base.to_string()),
        revision: new_rev,
        status: "updated".to_string(),
    })
}
