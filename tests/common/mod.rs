use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[allow(dead_code)]
pub struct TestFileLock {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

unsafe impl Send for TestFileLock {}

impl TestFileLock {
    #[allow(dead_code)]
    pub fn acquire_exclusive(path: &Path) -> Self {
        Self::acquire(path, true)
    }

    #[allow(dead_code)]
    pub fn acquire_shared(path: &Path) -> Self {
        Self::acquire(path, false)
    }

    fn acquire(path: &Path, exclusive: bool) -> Self {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE,
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx, OPEN_ALWAYS,
            OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::OVERLAPPED;

        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let wide: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let (access, disposition) = if exclusive {
            (GENERIC_READ | GENERIC_WRITE, OPEN_ALWAYS)
        } else if path.exists() {
            (GENERIC_READ, OPEN_EXISTING)
        } else {
            (GENERIC_READ | GENERIC_WRITE, OPEN_ALWAYS)
        };
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                disposition,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            );
            assert_ne!(
                handle, INVALID_HANDLE_VALUE,
                "open lock file failed: {path:?}"
            );
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let flags = if exclusive {
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY
            } else {
                LOCKFILE_FAIL_IMMEDIATELY
            };
            let ok = LockFileEx(handle, flags, 0, u32::MAX, u32::MAX, &mut overlapped);
            assert_ne!(ok, 0, "LockFileEx failed on {path:?}");
            Self { handle }
        }
    }
}

impl Drop for TestFileLock {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
        use windows_sys::Win32::System::IO::OVERLAPPED;
        unsafe {
            let mut overlapped: OVERLAPPED = std::mem::zeroed();
            let _ = UnlockFileEx(self.handle, 0, u32::MAX, u32::MAX, &mut overlapped);
            let _ = CloseHandle(self.handle);
        }
    }
}

#[allow(dead_code)]
pub fn run_with_timeout<T: Send + 'static>(
    timeout: Duration,
    f: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(timeout).ok()
}

#[allow(dead_code)]
pub fn run_exe_with_timeout(
    args: &[&str],
    home: &Path,
    dsh_home: Option<&Path>,
    input: &Value,
    timeout: Duration,
) -> (Option<std::process::Output>, Duration) {
    let mut cmd = Command::new(cuenib_exe());
    cmd.args(args)
        .env("USERPROFILE", home)
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dh) = dsh_home {
        cmd.env("DSH_HOME", dh);
    }
    let start = Instant::now();
    let mut child = cmd.spawn().expect("spawn cuenib");
    let bytes = serde_json::to_vec(input).expect("serialize input");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(&bytes)
        .expect("write stdin");
    drop(child.stdin.take());

    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(timeout) {
        Ok(res) => (Some(res.expect("wait output")), start.elapsed()),
        Err(_) => {
            let _ = Command::new("taskkill")
                .args(["/F", "/PID", &pid.to_string()])
                .output();
            (None, start.elapsed())
        }
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn cuenib_exe() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cuenib"))
}

pub fn create_temp_dir(label: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir = std::env::temp_dir()
        .join("cuenib-tests")
        .join(format!("{label}-{pid}-{id}-{nanos}"));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

pub struct Fixture {
    pub base_dir: PathBuf,
    pub home_dir: PathBuf,
    #[allow(dead_code)]
    pub workspace_dir: PathBuf,
    #[allow(dead_code)]
    pub default_session: String,
    pub mcp_cwd: PathBuf,
    mcp: Option<McpProc>,
}

struct McpProc {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Fixture {
    #[allow(dead_code)]
    pub fn new(label: &str) -> Self {
        let base_dir = create_temp_dir(label);
        let home_dir = base_dir.join("home");
        let workspace_dir = base_dir.join("workspace");
        let mcp_cwd = base_dir.join("mcp-cwd");
        std::fs::create_dir_all(&home_dir).expect("create home dir");
        std::fs::create_dir_all(&workspace_dir).expect("create workspace dir");
        std::fs::create_dir_all(&mcp_cwd).expect("create mcp cwd");
        Self {
            base_dir,
            home_dir,
            workspace_dir,
            default_session: format!("sess-{label}"),
            mcp_cwd,
            mcp: None,
        }
    }

    #[allow(dead_code)]
    pub fn root_dir(&self) -> PathBuf {
        self.home_dir.join(".gemini").join("cuenib")
    }

    pub fn hook(&self, payload: Value) -> Value {
        self.hook_in(&self.mcp_cwd, payload)
    }

    pub fn hook_in(&self, cwd: &Path, payload: Value) -> Value {
        let mut child = Command::new(cuenib_exe())
            .arg("hook")
            .current_dir(cwd)
            .env("USERPROFILE", &self.home_dir)
            .env("HOME", &self.home_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn cuenib hook");

        let input = serde_json::to_vec(&payload).expect("serialize hook payload");
        child
            .stdin
            .as_mut()
            .expect("hook stdin")
            .write_all(&input)
            .expect("write hook stdin");
        drop(child.stdin.take());

        let output = child.wait_with_output().expect("wait cuenib hook");
        assert!(
            output.status.success(),
            "cuenib hook failed: status={:?} stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("hook stdout utf8");
        serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
            panic!("invalid hook stdout JSON: {e}\nraw={stdout}");
        })
    }

    pub fn ensure_mcp(&mut self) {
        if self.mcp.is_some() {
            return;
        }
        let mut child = Command::new(cuenib_exe())
            .arg("mcp")
            .current_dir(&self.mcp_cwd)
            .env("USERPROFILE", &self.home_dir)
            .env("HOME", &self.home_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn cuenib mcp");

        let stdin = child.stdin.take().expect("mcp stdin");
        let stdout = BufReader::new(child.stdout.take().expect("mcp stdout"));
        let mut proc = McpProc {
            child,
            stdin,
            stdout,
            next_id: 1,
        };

        let init = proc.request(
            "initialize",
            json!({
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "cuenib-test", "version": "0.1.0" }
            }),
        );
        assert!(init.get("error").is_none(), "initialize error: {init}");
        proc.notify("notifications/initialized", json!({}));
        self.mcp = Some(proc);
    }

    #[allow(dead_code)]
    pub fn list_tools(&mut self) -> Value {
        self.ensure_mcp();
        self.mcp
            .as_mut()
            .expect("mcp running")
            .request("tools/list", json!({}))
    }

    pub fn pre_tool_use(
        &self,
        session: &str,
        workspace_paths: &[PathBuf],
        tool: &str,
        args: &Value,
    ) -> Value {
        let ws: Vec<String> = workspace_paths
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        self.hook(json!({
            "hookEventName": "PreToolUse",
            "conversationId": session,
            "workspacePaths": ws,
            "cwd": ws.first().cloned().unwrap_or_default(),
            "toolCall": {
                "id": "tc-1",
                "name": tool,
                "args": args
            }
        }))
    }

    #[allow(dead_code)]
    pub fn call(&mut self, tool: &str, args: Value) -> Value {
        let session = self.default_session.clone();
        let ws = vec![self.workspace_dir.clone()];
        self.call_bound(&session, &ws, tool, args)
    }

    pub fn call_bound(
        &mut self,
        session: &str,
        workspace_paths: &[PathBuf],
        tool: &str,
        args: Value,
    ) -> Value {
        let hook_out = self.pre_tool_use(session, workspace_paths, tool, &args);
        assert!(
            hook_out.get("decision").is_none(),
            "PreToolUse must not emit decision: {hook_out}"
        );
        let mut final_args = args;
        if let (Some(obj), Some(overwrite)) = (
            final_args.as_object_mut(),
            hook_out.get("overwrite").and_then(|v| v.as_object()),
        ) {
            for (k, v) in overwrite {
                obj.insert(k.clone(), v.clone());
            }
        }
        self.call_raw(Some(session), tool, final_args)
    }

    pub fn call_raw(&mut self, session: Option<&str>, tool: &str, args: Value) -> Value {
        self.ensure_mcp();
        let mut params = json!({
            "name": tool,
            "arguments": args
        });
        if let Some(sid) = session {
            params["_meta"] = json!({
                "antigravity.google/conversation_id": sid
            });
        }
        let resp = self
            .mcp
            .as_mut()
            .expect("mcp running")
            .request("tools/call", params);
        let result = resp.get("result").cloned().unwrap_or_else(|| {
            panic!("MCP tools/call missing result: {resp}");
        });
        let text = result
            .get("content")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("text"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let mut parsed: Value =
            serde_json::from_str(text).unwrap_or_else(|_| json!({ "raw": text }));
        if result
            .get("isError")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            && let Some(obj) = parsed.as_object_mut()
        {
            obj.insert("isError".to_string(), json!(true));
        }
        parsed
    }

    #[allow(dead_code)]
    pub fn restart_mcp(&mut self) {
        self.mcp = None;
    }

    #[allow(dead_code)]
    pub fn mcp_pid(&self) -> Option<u32> {
        self.mcp.as_ref().map(|m| m.child.id())
    }
}

impl McpProc {
    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        });
        let line = serde_json::to_string(&msg).expect("serialize jsonrpc request");
        writeln!(self.stdin, "{line}").expect("write mcp stdin");
        self.stdin.flush().expect("flush mcp stdin");

        loop {
            let mut buf = String::new();
            let n = self.stdout.read_line(&mut buf).expect("read mcp stdout");
            assert!(n > 0, "MCP server closed stdout unexpectedly");
            let val: Value = serde_json::from_str(buf.trim()).unwrap_or_else(|e| {
                panic!("invalid MCP stdout JSON: {e}\nline={buf}");
            });
            if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                return val;
            }
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        });
        let line = serde_json::to_string(&msg).expect("serialize jsonrpc notify");
        writeln!(self.stdin, "{line}").expect("write mcp notify");
        self.stdin.flush().expect("flush mcp notify");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        if let Some(mut mcp) = self.mcp.take() {
            let _ = mcp.child.kill();
            let _ = mcp.child.wait();
        }
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}
