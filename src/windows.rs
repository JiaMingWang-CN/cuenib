use crate::contracts::{CuenibError, Result};
use crate::host::{random_hex, sha256_hex};
use crate::scope::strip_verbatim_prefix;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BEGIN, FILE_DISPOSITION_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FileDispositionInfo,
    FlushFileBuffers, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    LOCKFILE_EXCLUSIVE_LOCK, LockFileEx, MoveFileExW, OPEN_ALWAYS, OPEN_EXISTING, ReadFile,
    SetEndOfFile, SetFileInformationByHandle, SetFilePointerEx, UnlockFileEx, VOLUME_NAME_DOS,
    WriteFile,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

const DELETE_ACCESS: u32 = 0x0001_0000;

fn to_wide_null(path: &Path) -> Vec<u16> {
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub struct GuardedHandle {
    handle: HANDLE,
}

impl GuardedHandle {
    pub fn as_raw(&self) -> HANDLE {
        self.handle
    }

    pub fn read_all(&self) -> Result<Vec<u8>> {
        unsafe {
            let mut new_pos: i64 = 0;
            if SetFilePointerEx(self.handle, 0, &mut new_pos, FILE_BEGIN) == 0 {
                return Err(CuenibError::io("failed to seek file to start"));
            }
            let mut out = Vec::new();
            let mut buf = [0u8; 8192];
            loop {
                let mut read: u32 = 0;
                let ok = ReadFile(
                    self.handle,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                );
                if ok == 0 {
                    return Err(CuenibError::io("failed to read guarded file"));
                }
                if read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..read as usize]);
            }
            Ok(out)
        }
    }

    pub fn replace_contents(&self, data: &[u8]) -> Result<()> {
        unsafe {
            let mut new_pos: i64 = 0;
            if SetFilePointerEx(self.handle, 0, &mut new_pos, FILE_BEGIN) == 0 {
                return Err(CuenibError::io("failed to seek guarded file"));
            }
            let mut written_total = 0usize;
            while written_total < data.len() {
                let remaining = &data[written_total..];
                let chunk = remaining.len().min(u32::MAX as usize) as u32;
                let mut written: u32 = 0;
                let ok = WriteFile(
                    self.handle,
                    remaining.as_ptr(),
                    chunk,
                    &mut written,
                    std::ptr::null_mut(),
                );
                if ok == 0 || written == 0 {
                    return Err(CuenibError::io("failed to write guarded file"));
                }
                written_total += written as usize;
            }
            if SetEndOfFile(self.handle) == 0 {
                return Err(CuenibError::io("failed to truncate guarded file"));
            }
            if FlushFileBuffers(self.handle) == 0 {
                return Err(CuenibError::io("failed to flush guarded file"));
            }
            Ok(())
        }
    }

    pub fn mark_delete(&self) -> Result<()> {
        unsafe {
            let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
            let ok = SetFileInformationByHandle(
                self.handle,
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            );
            if ok == 0 {
                return Err(CuenibError::unsafe_replace(format!(
                    "failed to delete guarded file (win32 {})",
                    GetLastError()
                )));
            }
            Ok(())
        }
    }
}

impl Drop for GuardedHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

pub struct ScopeLock {
    handle: HANDLE,
}

impl ScopeLock {
    pub fn acquire(scope_dir: &Path) -> Result<Self> {
        fs::create_dir_all(scope_dir)
            .map_err(|_| CuenibError::io("failed to create scope directory for locking"))?;
        let lock_path = scope_dir.join(".lock");
        let wide = to_wide_null(&lock_path);
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return Err(CuenibError::io("failed to open scope lock file"));
            }
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let ok = LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            );
            if ok == 0 {
                CloseHandle(handle);
                return Err(CuenibError::io("failed to acquire scope lock"));
            }
            Ok(Self { handle })
        }
    }
}

impl Drop for ScopeLock {
    fn drop(&mut self) {
        unsafe {
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let _ = UnlockFileEx(self.handle, 0, u32::MAX, u32::MAX, &mut overlapped);
            let _ = CloseHandle(self.handle);
        }
    }
}

fn validate_handle_safety(dir: &Path, handle: HANDLE) -> Result<()> {
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(CuenibError::unsafe_replace(
                "failed to query file handle information",
            ));
        }
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return Err(CuenibError::unsafe_replace(
                "reparse points cannot be modified",
            ));
        }
        if info.nNumberOfLinks > 1 {
            return Err(CuenibError::unsafe_replace(
                "hard-linked files cannot be safely replaced",
            ));
        }

        let mut buf = vec![0u16; 1024];
        let len =
            GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_DOS);
        if len == 0 || (len as usize) >= buf.len() {
            return Err(CuenibError::unsafe_replace(
                "failed to resolve final path for guarded handle",
            ));
        }
        let final_path = strip_verbatim_prefix(&PathBuf::from(String::from_utf16_lossy(
            &buf[..len as usize],
        )));
        let canon_dir = strip_verbatim_prefix(
            &fs::canonicalize(dir)
                .map_err(|_| CuenibError::scope_denied("scope directory unavailable"))?,
        );
        let dir_key = canon_dir.to_string_lossy().to_ascii_lowercase();
        let file_key = final_path.to_string_lossy().to_ascii_lowercase();
        let sep = if dir_key.ends_with('\\') || dir_key.ends_with('/') {
            ""
        } else {
            "\\"
        };
        if !file_key.starts_with(&format!("{dir_key}{sep}")) {
            return Err(CuenibError::scope_denied(
                "file handle resolves outside its scope directory",
            ));
        }
    }
    Ok(())
}

fn open_guarded_with_access(dir: &Path, path: &Path, access: u32) -> Result<GuardedHandle> {
    if crate::catalog::is_reparse_point(dir) || crate::catalog::is_reparse_point(path) {
        return Err(CuenibError::unsafe_replace(
            "reparse points cannot be modified",
        ));
    }
    let wide = to_wide_null(path);
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ, // Block concurrent external write AND delete/rename
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            let err = GetLastError();
            return Err(CuenibError::unsafe_replace(format!(
                "file is locked or inaccessible (win32 {err})"
            )));
        }
        let guarded = GuardedHandle { handle };
        validate_handle_safety(dir, guarded.as_raw())?;
        Ok(guarded)
    }
}

pub fn open_guarded_rw(dir: &Path, path: &Path) -> Result<GuardedHandle> {
    open_guarded_with_access(dir, path, GENERIC_READ | GENERIC_WRITE)
}

pub fn open_guarded_delete(dir: &Path, path: &Path) -> Result<GuardedHandle> {
    open_guarded_with_access(dir, path, GENERIC_READ | DELETE_ACCESS)
}

fn write_and_fsync(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| CuenibError::io("failed to create temporary transaction file"))?;
    std::io::Write::write_all(&mut f, bytes)
        .and_then(|_| f.sync_all())
        .map_err(|_| CuenibError::io("failed to flush temporary transaction file"))?;
    Ok(())
}

/// Exclusively creates `target` via flushed temp file + `MoveFileExW(..., 0)`.
/// Never overwrites an existing file (including Windows case-insensitive aliases).
pub fn exclusive_create_via_move(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    let nonce = random_hex(8)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("memory.md");
    let tmp = dir.join(format!("{file_name}.tx-{nonce}.tmp"));
    write_and_fsync(&tmp, bytes)?;

    let src_w = to_wide_null(&tmp);
    let dst_w = to_wide_null(target);
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        let _ = fs::remove_file(&tmp);
        if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS {
            return Err(CuenibError::exists("memory entry already exists"));
        }
        return Err(CuenibError::unsafe_replace(format!(
            "exclusive create failed (win32 {code})"
        )));
    }
    Ok(())
}

/// Safely updates an existing file while holding a `FILE_SHARE_READ` handle:
/// writes flushed `.bak` and `.new` journal files, overwrites + truncates + flushes
/// via the guarded handle, verifies read-back hash, cleans journals, drops the handle,
/// runs an optional post-close hook (for testing external races), and performs a
/// final disk re-read verification. On post-close mismatch returns `VERIFY_FAILED`
/// without rolling back or retrying.
pub fn guarded_update_with_journal<F>(
    dir: &Path,
    target: &Path,
    guarded: GuardedHandle,
    original_bytes: &[u8],
    new_bytes: &[u8],
    post_close_hook: F,
) -> Result<String>
where
    F: FnOnce(&Path),
{
    let nonce = random_hex(8)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("memory.md");
    let bak_path = dir.join(format!("{file_name}.tx-{nonce}.bak"));
    let new_path = dir.join(format!("{file_name}.tx-{nonce}.new"));

    write_and_fsync(&bak_path, original_bytes)?;
    write_and_fsync(&new_path, new_bytes)?;

    let expected_hash = sha256_hex(new_bytes);
    // On error, journal files remain intact so recovery can inspect or restore.
    guarded.replace_contents(new_bytes)?;

    let in_handle_bytes = guarded.read_all()?;
    if sha256_hex(&in_handle_bytes) != expected_hash {
        return Err(CuenibError::verify_failed(
            "in-handle verification failed after write; journal preserved",
        ));
    }

    // Journals are no longer needed once flushed and verified inside the guarded handle.
    let _ = fs::remove_file(&bak_path);
    let _ = fs::remove_file(&new_path);

    // Release FILE_SHARE_READ handle, then run optional hook and re-read from disk.
    drop(guarded);
    post_close_hook(target);

    let disk_bytes = fs::read(target).map_err(|_| {
        CuenibError::verify_failed("failed to re-read memory file after write; please re-read")
    })?;
    let actual_hash = sha256_hex(&disk_bytes);
    if actual_hash != expected_hash {
        return Err(CuenibError::verify_failed(
            "post-write verification mismatch; file may have changed externally. Please re-read; no rollback performed",
        ));
    }
    Ok(actual_hash)
}

/// Restores missing target files from orphaned `.tx-*.bak` (or `.tx-*.new`)
/// transaction files without ever overwriting an existing valid target.
pub fn recover_orphaned_tx(dir: &Path) -> Result<usize> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut recovered = 0usize;
    let Ok(entries) = fs::read_dir(dir) else {
        return Ok(0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let Some(tx_pos) = name.find(".tx-") else {
            continue;
        };
        let target_name = &name[..tx_pos];
        if !target_name.ends_with(".md") {
            continue;
        }
        let target = dir.join(target_name);
        if name.ends_with(".bak") || name.ends_with(".new") {
            if !target.exists() {
                let bytes = match fs::read(&path) {
                    Ok(b) => b,
                    Err(_) => continue,
                };
                if exclusive_create_via_move(dir, &target, &bytes).is_ok() {
                    let _ = fs::remove_file(&path);
                    recovered += 1;
                }
            } else {
                // Target already exists: do not overwrite it. Leave or clean only valid duplicates.
                if let (Ok(t_bytes), Ok(j_bytes)) = (fs::read(&target), fs::read(&path))
                    && !t_bytes.is_empty()
                    && sha256_hex(&t_bytes) == sha256_hex(&j_bytes)
                {
                    let _ = fs::remove_file(&path);
                }
            }
        }
    }
    Ok(recovered)
}
