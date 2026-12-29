use crate::contracts::{CuenibError, Result};
use crate::host::{random_hex, sha256_hex};
use crate::scope::strip_verbatim_prefix;
use std::cell::Cell;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS,
    ERROR_FILE_NOT_FOUND, ERROR_LOCK_VIOLATION, ERROR_WRITE_PROTECT, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BEGIN, FILE_DISPOSITION_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileDispositionInfo, FlushFileBuffers, GetFileInformationByHandle, GetFinalPathNameByHandleW,
    LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH, MoveFileExW, OPEN_ALWAYS, OPEN_EXISTING, ReadFile, SetEndOfFile,
    SetFileInformationByHandle, SetFilePointerEx, UnlockFileEx, VOLUME_NAME_DOS, WriteFile,
};
use windows_sys::Win32::System::IO::OVERLAPPED;

const DELETE_ACCESS: u32 = 0x0001_0000;
const FILE_READ_ATTRIBUTES: u32 = 0x0080;
pub(crate) const REQUEST_LOCK_BUDGET_MS: u64 = 8_000;
pub(crate) const SINGLE_LOCK_MAX_WAIT_MS: u64 = 3_000;

thread_local! {
    static LOCK_DEADLINE: Cell<Option<Instant>> = const { Cell::new(None) };
}

struct DeadlineGuard {
    prev: Option<Instant>,
}

impl Drop for DeadlineGuard {
    fn drop(&mut self) {
        LOCK_DEADLINE.with(|d| d.set(self.prev));
    }
}

/// Runs a synchronous request within a shared monotonic lock-wait budget.
/// Nested calls inherit the outer deadline; exiting restores the previous state.
pub(crate) fn with_lock_budget<T>(run: impl FnOnce() -> T) -> T {
    let prev = LOCK_DEADLINE.with(|d| {
        let cur = d.get();
        if cur.is_none() {
            d.set(Some(
                Instant::now() + Duration::from_millis(REQUEST_LOCK_BUDGET_MS),
            ));
        }
        cur
    });
    let _guard = DeadlineGuard { prev };
    run()
}

pub(crate) fn compute_lock_wait_ms(remaining_budget_ms: Option<u64>) -> u64 {
    match remaining_budget_ms {
        Some(rem) => rem.min(SINGLE_LOCK_MAX_WAIT_MS),
        None => SINGLE_LOCK_MAX_WAIT_MS,
    }
}

fn remaining_budget_ms() -> Option<u64> {
    LOCK_DEADLINE.with(|d| {
        d.get().map(|deadline| {
            let now = Instant::now();
            if now >= deadline {
                0
            } else {
                let dur = deadline.duration_since(now);
                u64::try_from(dur.as_millis()).unwrap_or(u64::MAX)
            }
        })
    })
}

fn lock_file_bounded(handle: HANDLE, flags: u32, label: &str) -> Result<()> {
    let wait_ms = compute_lock_wait_ms(remaining_budget_ms());
    let lock_deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut backoff_ms: u64 = 5;

    loop {
        unsafe {
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let ok = LockFileEx(
                handle,
                flags | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            );
            if ok != 0 {
                return Ok(());
            }
            let code = GetLastError();
            if code != ERROR_LOCK_VIOLATION {
                return Err(CuenibError::io(format!(
                    "failed to acquire {label} (win32 {code})"
                )));
            }
        }
        let now = Instant::now();
        if now >= lock_deadline {
            return Err(CuenibError::io(format!(
                "{label} timed out; no changes were committed"
            )));
        }
        let sleep_dur = Duration::from_millis(backoff_ms).min(lock_deadline.duration_since(now));
        std::thread::sleep(sleep_dur);
        backoff_ms = (backoff_ms * 2).min(25);
    }
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    // Rust fs supports extended paths; direct Win32 calls need the prefix too.
    let extended;
    let path = if path.is_absolute() && !path.starts_with(r"\\?\") && path.as_os_str().len() >= 240
    {
        extended = fs::canonicalize(path.parent().unwrap_or(path))
            .ok()
            .and_then(|parent| path.file_name().map(|name| parent.join(name)));
        extended.as_deref().unwrap_or(path)
    } else {
        path
    };
    OsStr::new(path)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

// Capture file identity from the same open handle as the bytes. A byte digest
// alone cannot distinguish replacement with a newly created copy.
fn file_info(handle: HANDLE) -> Result<BY_HANDLE_FILE_INFORMATION> {
    unsafe {
        let mut info: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
        if GetFileInformationByHandle(handle, &mut info) == 0 {
            return Err(CuenibError::unsafe_replace(
                "failed to query file handle information",
            ));
        }
        Ok(info)
    }
}

fn instance(handle: HANDLE) -> Result<String> {
    let info = file_info(handle)?;
    Ok(format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}",
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
        info.ftCreationTime.dwHighDateTime,
        info.ftCreationTime.dwLowDateTime
    ))
}

pub(crate) fn read_instance(path: &Path) -> Result<(Vec<u8>, String)> {
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|_| CuenibError::io("cannot open memory"))?;
    let info = file_info(file.as_raw_handle())?;
    if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err(CuenibError::scope_denied(
            "reparse points cannot be read as memory files",
        ));
    }
    if info.nNumberOfLinks > 1 {
        return Err(CuenibError::unsafe_replace(
            "hard-linked files cannot be read as memory files",
        ));
    }
    let id = format!(
        "{:08x}{:08x}{:08x}{:08x}{:08x}",
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
        info.ftCreationTime.dwHighDateTime,
        info.ftCreationTime.dwLowDateTime
    );
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| CuenibError::io("cannot read memory"))?;
    Ok((bytes, id))
}

pub(crate) fn file_instance_of(file: &fs::File) -> Result<String> {
    instance(file.as_raw_handle())
}

pub struct GuardedHandle {
    handle: HANDLE,
}

impl GuardedHandle {
    pub fn as_raw(&self) -> HANDLE {
        self.handle
    }

    pub(crate) fn instance(&self) -> Result<String> {
        instance(self.handle)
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

    // Rename the exact file we validated, keeping writers excluded until the
    // new contents are flushed. Zero initialization leaves ReplaceIfExists off.
    fn rename_exclusive(&self, dest: &Path) -> Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_RENAME_INFO, FileRenameInfo};
        let wide = to_wide_null(dest);
        let bytes = (wide.len() - 1) * size_of::<u16>();
        let size = size_of::<FILE_RENAME_INFO>() + bytes;
        let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
        let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: usize provides pointer alignment on Windows. The allocation
        // includes the trailing UTF-16 array plus its terminating zero.
        unsafe {
            (*info).FileNameLength = bytes as u32;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
                wide.len(),
            );
            if SetFileInformationByHandle(self.handle, FileRenameInfo, info.cast(), size as u32)
                == 0
            {
                let code = GetLastError();
                if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS {
                    return Err(CuenibError::exists("rename target already exists"));
                }
                return Err(CuenibError::unsafe_replace(format!(
                    "exclusive rename failed (win32 {code})"
                )));
            }
        }
        Ok(())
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
        if crate::catalog::is_reparse_point(scope_dir)
            || crate::catalog::is_reparse_point(&lock_path)
        {
            return Err(CuenibError::scope_denied("cannot lock a linked scope"));
        }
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
            if let Err(err) = validate_handle_safety(scope_dir, handle) {
                CloseHandle(handle);
                return Err(err);
            }
            if let Err(err) = lock_file_bounded(handle, LOCKFILE_EXCLUSIVE_LOCK, "scope lock") {
                CloseHandle(handle);
                return Err(err);
            }
            Ok(Self { handle })
        }
    }

    /// Acquires a shared read lock on an already-existing `scope_dir`.
    /// Returns `Ok(None)` ONLY when the directory is confirmed read-only and no `.lock` exists.
    /// Never creates `scope_dir`.
    pub fn shared(scope_dir: &Path) -> Result<Option<Self>> {
        let lock_path = scope_dir.join(".lock");
        if crate::catalog::is_reparse_point(scope_dir)
            || crate::catalog::is_reparse_point(&lock_path)
        {
            return Err(CuenibError::scope_denied("cannot lock a linked scope"));
        }
        let wide = to_wide_null(&lock_path);
        unsafe {
            // Step 1: prefer read-only open for an existing lock file.
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if handle != INVALID_HANDLE_VALUE {
                if let Err(err) = validate_handle_safety(scope_dir, handle) {
                    CloseHandle(handle);
                    return Err(err);
                }
                if let Err(err) = lock_file_bounded(handle, 0, "shared scope lock") {
                    CloseHandle(handle);
                    return Err(err);
                }
                return Ok(Some(Self { handle }));
            }

            let err = GetLastError();
            if err != ERROR_FILE_NOT_FOUND {
                return Err(CuenibError::io(format!(
                    "failed to open existing scope lock file (win32 {err})"
                )));
            }

            // Step 2: lock file does not exist; try creating it with RW access.
            let handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            if handle != INVALID_HANDLE_VALUE {
                if let Err(err) = validate_handle_safety(scope_dir, handle) {
                    CloseHandle(handle);
                    return Err(err);
                }
                if let Err(err) = lock_file_bounded(handle, 0, "shared scope lock") {
                    CloseHandle(handle);
                    return Err(err);
                }
                return Ok(Some(Self { handle }));
            }

            let create_err = GetLastError();
            if create_err == ERROR_ACCESS_DENIED || create_err == ERROR_WRITE_PROTECT {
                // Re-check whether a concurrent process just created `.lock`.
                if fs::symlink_metadata(&lock_path).is_ok() {
                    if crate::catalog::is_reparse_point(&lock_path) {
                        return Err(CuenibError::scope_denied("cannot lock a linked scope"));
                    }
                    let retry = CreateFileW(
                        wide.as_ptr(),
                        GENERIC_READ,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        std::ptr::null(),
                        OPEN_EXISTING,
                        FILE_ATTRIBUTE_NORMAL,
                        std::ptr::null_mut(),
                    );
                    if retry == INVALID_HANDLE_VALUE {
                        return Err(CuenibError::io(format!(
                            "scope lock exists but cannot be opened (win32 {})",
                            GetLastError()
                        )));
                    }
                    if let Err(err) = validate_handle_safety(scope_dir, retry) {
                        CloseHandle(retry);
                        return Err(err);
                    }
                    if let Err(err) = lock_file_bounded(retry, 0, "shared scope lock") {
                        CloseHandle(retry);
                        return Err(err);
                    }
                    return Ok(Some(Self { handle: retry }));
                }
                // Confirmed absent in a read-only directory.
                return Ok(None);
            }

            Err(CuenibError::io(format!(
                "failed to create scope lock file (win32 {create_err})"
            )))
        }
    }

    /// Single non-blocking attempt to acquire an exclusive lock for cache maintenance.
    /// Returns `Ok(None)` immediately when busy, read-only, or out of lock budget.
    pub fn try_exclusive(scope_dir: &Path) -> Result<Option<Self>> {
        if remaining_budget_ms() == Some(0) {
            return Ok(None);
        }
        let lock_path = scope_dir.join(".lock");
        if crate::catalog::is_reparse_point(scope_dir)
            || crate::catalog::is_reparse_point(&lock_path)
        {
            return Err(CuenibError::scope_denied("cannot lock a linked scope"));
        }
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
                let err = GetLastError();
                if err == ERROR_ACCESS_DENIED || err == ERROR_WRITE_PROTECT {
                    return Ok(None);
                }
                return Err(CuenibError::io(format!(
                    "failed to open scope lock file (win32 {err})"
                )));
            }
            if let Err(err) = validate_handle_safety(scope_dir, handle) {
                CloseHandle(handle);
                return Err(err);
            }
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let ok = LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            );
            if ok != 0 {
                return Ok(Some(Self { handle }));
            }
            let code = GetLastError();
            CloseHandle(handle);
            if code == ERROR_LOCK_VIOLATION {
                return Ok(None);
            }
            Err(CuenibError::io(format!(
                "failed to try exclusive scope lock (win32 {code})"
            )))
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

/// Cross-process exclusive lock for per-session state updates.
/// Lock ordering rule: always acquire `SessionLock` BEFORE `ScopeLock`.
pub(crate) struct SessionLock {
    handle: HANDLE,
}

impl SessionLock {
    pub(crate) fn acquire(root: &Path, session_id: &str) -> Result<Self> {
        let host_sub = crate::host::current_host_dir_name();
        let sessions_dir = ensure_dir_chain_safe(
            root,
            &["runtime", host_sub, "sessions"],
            CuenibError::root_conflict,
        )?;
        let key = sha256_hex(session_id.as_bytes());
        let lock_path = sessions_dir.join(format!("{}.lock", &key[..32]));
        if crate::catalog::is_reparse_point(&lock_path) {
            return Err(CuenibError::scope_denied(
                "cannot lock a linked session lock file",
            ));
        }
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
                return Err(CuenibError::io("failed to open session lock file"));
            }
            if let Err(err) = validate_handle_safety(&sessions_dir, handle) {
                CloseHandle(handle);
                return Err(err);
            }
            if let Err(err) = lock_file_bounded(handle, LOCKFILE_EXCLUSIVE_LOCK, "session lock") {
                CloseHandle(handle);
                return Err(err);
            }
            Ok(Self { handle })
        }
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        unsafe {
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let _ = UnlockFileEx(self.handle, 0, u32::MAX, u32::MAX, &mut overlapped);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Non-blocking cross-process exclusive lock for background extractor runs.
/// Returns `Ok(None)` immediately if another extractor owns the session lock.
pub(crate) struct ExtractLock {
    handle: HANDLE,
}

impl ExtractLock {
    pub(crate) fn try_acquire(root: &Path, session_id: &str) -> Result<Option<Self>> {
        let host_sub = crate::host::current_host_dir_name();
        let dir = ensure_dir_chain_safe(
            root,
            &["runtime", host_sub, "extractor"],
            CuenibError::root_conflict,
        )?;
        let key = sha256_hex(session_id.as_bytes());
        let lock_path = dir.join(format!("{}.lock", &key[..32]));
        if crate::catalog::is_reparse_point(&lock_path) {
            return Err(CuenibError::scope_denied(
                "cannot lock a linked extractor lock file",
            ));
        }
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
                return Err(CuenibError::io("failed to open extractor lock file"));
            }
            if let Err(err) = validate_handle_safety(&dir, handle) {
                CloseHandle(handle);
                return Err(err);
            }
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let ok = LockFileEx(
                handle,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                u32::MAX,
                u32::MAX,
                &mut overlapped,
            );
            if ok != 0 {
                return Ok(Some(Self { handle }));
            }
            let code = GetLastError();
            CloseHandle(handle);
            if code == ERROR_LOCK_VIOLATION {
                return Ok(None);
            }
            Err(CuenibError::io(format!(
                "failed to acquire extractor lock (win32 {code})"
            )))
        }
    }
}

impl Drop for ExtractLock {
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
        let info = file_info(handle)?;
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

        let mut buf = vec![0u16; dir.as_os_str().len() + 512];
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

pub(crate) fn open_guarded_rename(dir: &Path, path: &Path) -> Result<GuardedHandle> {
    open_guarded_with_access(dir, path, GENERIC_READ | GENERIC_WRITE | DELETE_ACCESS)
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

    let result = move_exclusive(&tmp, target);
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

pub(crate) fn move_exclusive(source: &Path, target: &Path) -> Result<()> {
    let src_w = to_wide_null(source);
    let dst_w = to_wide_null(target);
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), 0) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS {
            return Err(CuenibError::exists("memory entry already exists"));
        }
        return Err(CuenibError::unsafe_replace(format!(
            "exclusive create failed (win32 {code})"
        )));
    }
    Ok(())
}

/// Validates that an existing regular file at `target` is not a reparse point,
/// not hard-linked, and resolves inside `dir`.
pub(crate) fn verify_existing_file_safe(dir: &Path, target: &Path) -> Result<()> {
    if crate::catalog::is_reparse_point(dir) || crate::catalog::is_reparse_point(target) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted",
        ));
    }
    let meta = match fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect target metadata: {err}"
            )));
        }
    };
    if !meta.is_file() {
        return Err(CuenibError::unsafe_replace(
            "target path is not a regular file",
        ));
    }
    let wide = to_wide_null(target);
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            let code = GetLastError();
            return Err(CuenibError::io(format!(
                "failed to inspect target handle (win32 {code})"
            )));
        }
        let res = validate_handle_safety(dir, handle);
        CloseHandle(handle);
        res
    }
}

/// Atomically replaces `target` inside `dir` via an exclusively created, flushed
/// temp file. Refuses to replace reparse points, hard links, or paths outside `dir`.
pub(crate) fn write_safe_replace(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    if crate::catalog::is_reparse_point(dir) || crate::catalog::is_reparse_point(target) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted",
        ));
    }
    let exists = match fs::symlink_metadata(target) {
        Ok(_) => {
            verify_existing_file_safe(dir, target)?;
            true
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect replace target: {err}"
            )));
        }
    };

    let nonce = random_hex(8)?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = dir.join(format!("{file_name}.tmp-{nonce}"));
    write_and_fsync(&tmp, bytes)?;

    let res = if exists {
        let src_w = to_wide_null(&tmp);
        let dst_w = to_wide_null(target);
        let ok = unsafe {
            MoveFileExW(
                src_w.as_ptr(),
                dst_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            Err(CuenibError::io(format!(
                "safe replace failed (win32 {code})"
            )))
        } else {
            Ok(())
        }
    } else {
        move_exclusive(&tmp, target)
    };
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Atomic temp-file + `fs::rename` replacement for ephemeral runtime state.
/// Keeps all reparse/hardlink/containment checks without `sync_all()` or
/// `MOVEFILE_WRITE_THROUGH`.
pub(crate) fn write_safe_replace_ephemeral(dir: &Path, target: &Path, bytes: &[u8]) -> Result<()> {
    if crate::catalog::is_reparse_point(dir) || crate::catalog::is_reparse_point(target) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted",
        ));
    }
    match fs::symlink_metadata(target) {
        Ok(_) => {
            verify_existing_file_safe(dir, target)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect state target: {err}"
            )));
        }
    }
    let nonce = random_hex(4)?;
    let stem = target
        .file_stem()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    let stem_prefix: String = stem.chars().take(12).collect();
    let tmp = dir.join(format!(".{stem_prefix}.tmp.{nonce}"));
    let write_res = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .and_then(|mut f| std::io::Write::write_all(&mut f, bytes));
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(CuenibError::io("failed to write temporary state file"));
    }
    let res = fs::rename(&tmp, target)
        .map_err(|err| CuenibError::io(format!("safe replace failed: {err}")));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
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
    rename: bool,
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
    // A rename journal must never be replayed as an ordinary update: the
    // old name may still exist, or another writer may own the destination.
    let prefix = if rename {
        format!(".rename-{nonce}-{file_name}")
    } else {
        format!("{file_name}.tx-{nonce}")
    };
    let bak_path = dir.join(format!("{prefix}.bak"));
    let new_path = dir.join(format!("{prefix}.new"));

    write_and_fsync(&bak_path, original_bytes)?;
    write_and_fsync(&new_path, new_bytes)?;

    if rename && let Err(err) = guarded.rename_exclusive(target) {
        let _ = fs::remove_file(&bak_path);
        let _ = fs::remove_file(&new_path);
        return Err(err);
    }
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

/// Ensures each directory segment under `base` exists and is a regular directory
/// (not a reparse point). Stops immediately if any existing component is a link.
pub(crate) fn ensure_dir_chain_safe(
    base: &Path,
    segments: &[&str],
    link_err: fn(String) -> CuenibError,
) -> Result<PathBuf> {
    if crate::catalog::is_reparse_point(base) {
        return Err(link_err("base directory is a reparse point".to_string()));
    }
    let mut cur = base.to_path_buf();
    for seg in segments {
        use std::os::windows::fs::MetadataExt;
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                    return Err(link_err(format!("directory '{seg}' is a reparse point")));
                }
                if !meta.is_dir() {
                    return Err(link_err(format!("path '{seg}' is not a directory")));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(create_err) = fs::create_dir(&cur)
                    && create_err.kind() != std::io::ErrorKind::AlreadyExists
                {
                    return Err(CuenibError::io(format!(
                        "failed to create directory '{seg}': {create_err}"
                    )));
                }
                if crate::catalog::is_reparse_point(&cur) {
                    return Err(link_err(format!("directory '{seg}' is a reparse point")));
                }
            }
            Err(err) => {
                return Err(CuenibError::io(format!(
                    "failed to inspect directory '{seg}': {err}"
                )));
            }
        }
    }
    Ok(cur)
}

/// Reads a regular file inside `dir` after verifying on the open handle that it is
/// not a reparse point, not hard-linked, and resolves inside `dir`.
pub(crate) fn read_safe_file(dir: &Path, path: &Path) -> Result<Vec<u8>> {
    if crate::catalog::is_reparse_point(dir) || crate::catalog::is_reparse_point(path) {
        return Err(CuenibError::scope_denied(
            "reparse points are not permitted",
        ));
    }
    let wide = to_wide_null(path);
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            let code = GetLastError();
            return Err(CuenibError::io(format!(
                "failed to open file safely (win32 {code})"
            )));
        }
        let guarded = GuardedHandle { handle };
        validate_handle_safety(dir, guarded.as_raw())?;
        guarded.read_all()
    }
}

/// Restores missing target files from orphaned `.tx-*.bak` (or `.tx-*.new`)
/// transaction files without ever overwriting an existing valid target.
pub fn recover_orphaned_tx(dir: &Path) -> Result<usize> {
    let meta = match fs::symlink_metadata(dir) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => {
            return Err(CuenibError::io(format!(
                "failed to inspect transaction directory: {err}"
            )));
        }
    };
    if crate::catalog::meta_is_reparse_point(&meta) {
        return Err(CuenibError::scope_denied(
            "scope directory is a reparse point",
        ));
    }
    let mut recovered = 0usize;
    let scan_error =
        |err| CuenibError::io(format!("failed to enumerate transaction directory: {err}"));
    for entry in fs::read_dir(dir).map_err(scan_error)? {
        let path = entry.map_err(scan_error)?.path();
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
            // Reject linked or hard-linked transaction files instead of reading/removing them.
            verify_existing_file_safe(dir, &path)?;
            if !target.exists() {
                let bytes = match read_safe_file(dir, &path) {
                    Ok(b) => b,
                    Err(err) if err.code == "SCOPE_DENIED" || err.code == "UNSAFE_REPLACE" => {
                        return Err(err);
                    }
                    Err(_) => continue,
                };
                if exclusive_create_via_move(dir, &target, &bytes).is_ok() {
                    let _ = fs::remove_file(&path);
                    recovered += 1;
                }
            } else {
                // Target already exists: do not overwrite it. Leave or clean only valid duplicates.
                if let (Ok(t_bytes), Ok(j_bytes)) =
                    (read_safe_file(dir, &target), read_safe_file(dir, &path))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compute_lock_wait_caps_at_remaining_budget_and_3000ms() {
        assert_eq!(compute_lock_wait_ms(Some(0)), 0);
        assert_eq!(compute_lock_wait_ms(Some(1)), 1);
        assert_eq!(compute_lock_wait_ms(Some(2999)), 2999);
        assert_eq!(compute_lock_wait_ms(Some(3000)), 3000);
        assert_eq!(compute_lock_wait_ms(Some(3001)), 3000);
        assert_eq!(compute_lock_wait_ms(None), 3000);
    }
}
