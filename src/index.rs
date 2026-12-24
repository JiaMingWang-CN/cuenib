use crate::contracts::{CuenibError, Entry, Result, Scope};
use crate::host::sha256_hex;
use serde::{Deserialize, Serialize};

pub const MAX_INDEX_BYTES: usize = 16384;
pub const WARN_THRESHOLD_BYTES: usize = 13107; // 80% of 16384 (floor)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageItem {
    pub scope: Scope,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub summary_stale: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub needs_read: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash_id: Option<String>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub warn: bool,
    pub items: Vec<PageItem>,
    pub remaining_names: usize,
    pub remaining_descriptions: usize,
    pub next: Option<String>,
    pub rendered_bytes: usize,
}

pub fn catalog_digest(entries: &[Entry]) -> String {
    let mut parts = Vec::with_capacity(entries.len());
    for e in entries {
        parts.push(format!(
            "{}:{}:{}:{}:{}:{}",
            e.scope.as_str(),
            e.id,
            e.revision,
            e.summary_stale as u8,
            e.needs_read as u8,
            e.trash_id.as_deref().unwrap_or("")
        ));
    }
    let full = sha256_hex(parts.join("\n").as_bytes());
    full[..16].to_string()
}

pub fn render_injection_bytes(page: &Page) -> usize {
    serde_json::to_vec(page)
        .map(|b| b.len())
        .unwrap_or(usize::MAX)
}

fn parse_cursor(cursor: &str, expected_digest: &str, total: usize) -> Result<(usize, usize)> {
    let mut parts = cursor.split(':');
    let digest = parts
        .next()
        .ok_or_else(|| CuenibError::invalid_input("invalid cursor format"))?;
    let name_off: usize = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CuenibError::invalid_input("invalid cursor name offset"))?;
    let desc_off: usize = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CuenibError::invalid_input("invalid cursor description offset"))?;
    if parts.next().is_some() {
        return Err(CuenibError::invalid_input("invalid cursor format"));
    }
    if digest != expected_digest {
        return Err(CuenibError::stale_cursor(
            "directory changed since cursor was issued; list from the beginning",
        ));
    }
    if name_off > total || desc_off > total {
        return Err(CuenibError::stale_cursor("cursor offset out of range"));
    }
    Ok((name_off, desc_off))
}

fn stabilize_page(page: &mut Page) {
    page.warn = false;
    page.rendered_bytes = 0;
    let mut size = render_injection_bytes(page);
    for _ in 0..4 {
        page.rendered_bytes = size;
        page.warn = size > WARN_THRESHOLD_BYTES;
        let next_size = render_injection_bytes(page);
        if next_size == size {
            break;
        }
        size = next_size;
    }
    page.rendered_bytes = size;
    page.warn = size > WARN_THRESHOLD_BYTES;
}

fn make_name_item(entry: &Entry) -> PageItem {
    PageItem {
        scope: entry.scope,
        id: entry.id.clone(),
        name: if entry.name == entry.id {
            None
        } else {
            Some(entry.name.clone())
        },
        description: None,
        summary_stale: entry.summary_stale,
        needs_read: entry.needs_read,
        trash_id: entry.trash_id.clone(),
    }
}

/// Paginates memory entries strictly within `MAX_INDEX_BYTES` (16 KiB) measured
/// on the actual escaped UTF-8 JSON representation.
///
/// Phase 1 (`name_start < entries.len()`): packs names and IDs first (omitting
/// duplicate `name` when `name == id`). Only when all names fit on page 1
/// (`name_start == 0 && name_end == entries.len()`) are complete descriptions
/// attached inline while space remains.
///
/// Phase 2 (`name_start == entries.len() && desc_start < entries.len()`):
/// continues yielding full descriptions in subsequent pages. An oversized
/// single entry whose description alone exceeds `MAX_INDEX_BYTES` is emitted
/// with `description: None` so pagination always advances and stays readable.
pub fn page(entries: &[Entry], cursor: Option<&str>) -> Result<Page> {
    let digest = catalog_digest(entries);
    let (name_start, desc_start) = match cursor {
        Some(c) if !c.is_empty() => parse_cursor(c, &digest, entries.len())?,
        _ => (0, 0),
    };

    let mut page = Page {
        warn: false,
        items: Vec::new(),
        remaining_names: 0,
        remaining_descriptions: 0,
        next: None,
        rendered_bytes: 0,
    };

    if entries.is_empty() {
        stabilize_page(&mut page);
        return Ok(page);
    }

    let mut name_end = name_start;
    let mut desc_end = desc_start;

    if name_start < entries.len() {
        // Phase 1: pack names/IDs first.
        for entry in &entries[name_start..] {
            page.items.push(make_name_item(entry));
            let next_idx = name_end + 1;
            page.remaining_names = entries.len().saturating_sub(next_idx);
            page.remaining_descriptions = entries.len().saturating_sub(desc_start);
            page.next = Some(format!("{digest}:{next_idx}:{desc_start}"));
            page.warn = true;
            page.rendered_bytes = MAX_INDEX_BYTES;
            let bytes = render_injection_bytes(&page);
            if bytes > MAX_INDEX_BYTES && page.items.len() > 1 {
                page.items.pop();
                break;
            }
            name_end = next_idx;
            if bytes > MAX_INDEX_BYTES {
                // Single oversized name entry: emit it to ensure progress.
                break;
            }
        }

        // Only attach descriptions inline when ALL names fit on page 1.
        if name_start == 0 && name_end == entries.len() {
            for offset in 0..page.items.len() {
                let entry_idx = offset;
                if entry_idx < desc_start {
                    continue;
                }
                page.items[offset].description = Some(entries[entry_idx].description.clone());
                let candidate_desc_end = entry_idx + 1;
                page.remaining_names = 0;
                page.remaining_descriptions = entries.len().saturating_sub(candidate_desc_end);
                page.next = if page.remaining_descriptions > 0 {
                    Some(format!("{digest}:{name_end}:{candidate_desc_end}"))
                } else {
                    None
                };
                page.warn = true;
                page.rendered_bytes = MAX_INDEX_BYTES;
                let bytes = render_injection_bytes(&page);
                if bytes > MAX_INDEX_BYTES {
                    page.items[offset].description = None;
                    break;
                }
                desc_end = candidate_desc_end;
            }
        }
    } else if desc_start < entries.len() {
        // Phase 2: paginate remaining descriptions without re-emitting name-only items.
        for entry in &entries[desc_start..] {
            let mut item = make_name_item(entry);
            item.description = Some(entry.description.clone());
            page.items.push(item);
            let next_desc = desc_end + 1;
            page.remaining_names = 0;
            page.remaining_descriptions = entries.len().saturating_sub(next_desc);
            page.next = if page.remaining_descriptions > 0 {
                Some(format!("{digest}:{name_end}:{next_desc}"))
            } else {
                None
            };
            page.warn = true;
            page.rendered_bytes = MAX_INDEX_BYTES;
            let bytes = render_injection_bytes(&page);
            if bytes > MAX_INDEX_BYTES {
                if page.items.len() > 1 {
                    page.items.pop();
                    break;
                }
                // Single entry description exceeds 16 KiB: omit misleading truncation,
                // keep readable entry pointer, and advance cursor.
                page.items[0].description = None;
                desc_end = next_desc;
                break;
            }
            desc_end = next_desc;
        }
    }

    page.remaining_names = entries.len().saturating_sub(name_end);
    page.remaining_descriptions = entries.len().saturating_sub(desc_end);
    page.next = if page.remaining_names > 0 || page.remaining_descriptions > 0 {
        Some(format!("{digest}:{name_end}:{desc_end}"))
    } else {
        None
    };

    stabilize_page(&mut page);

    // Final safety guarantee: never exceed MAX_INDEX_BYTES when warn=true flips JSON width.
    if page.rendered_bytes > MAX_INDEX_BYTES && page.items.len() > 1 {
        if let Some(last_with_desc) = page
            .items
            .iter_mut()
            .rev()
            .find(|i| i.description.is_some())
        {
            last_with_desc.description = None;
            desc_end = desc_end.saturating_sub(1);
            page.remaining_descriptions = entries.len().saturating_sub(desc_end);
            page.next = Some(format!("{digest}:{name_end}:{desc_end}"));
        } else {
            page.items.pop();
            name_end = name_end.saturating_sub(1);
            page.remaining_names = entries.len().saturating_sub(name_end);
            page.next = Some(format!("{digest}:{name_end}:{desc_end}"));
        }
        stabilize_page(&mut page);
    }

    Ok(page)
}
