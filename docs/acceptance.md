# Cuenib 验收记录（v0.1.0 正式发布版）

> **历史归档提示**：本记录为 `v0.1.0`（2026-12-24，v1 存储格式与 `~/.gemini/cuenib/` 单宿主时代）的历史实测归档。现行跨宿主共享存储（`~/.cuenib/`、运行态隔离与并发锁）请参见[共享记忆库验证记录（2026-12-27）](validation/2026-12-27-shared-memory-windows.md)。

日期：2026-12-24。基线：[设计规格 v1.3](specs/2026-12-24-cuenib-design.md) · [实施计划](plans/2026-12-24-cuenib.md) · [Task 0 实验](validation/2026-12-24-windows.md) · [DSH 0.4.0-alpha.1 验证记录（2026-12-25）](validation/2026-12-25-dsh-windows.md)。

> **状态更新（2026-12-24）**：已在当前 Windows 本机安装至 `%USERPROFILE%\.gemini\config\plugins\cuenib\` 并完成真实 **AGY CLI 1.6.4** 与 **AGY Desktop 44.9.1** 实机验收（含实机发现并修复的 `cuenib_cuenib` 宿主命名空间兼容缺陷）；已准备 `v0.1.0` 正式发布。所有测试均在隔离临时仓库或专用测试条目下运行，测试完毕后已清理临时数据，未触碰个人记忆库。

## 1. 直接依赖清单（对应 `Cargo.lock`）

| Crate | 版本 / 需求 | 许可 | 选择依据 |
| --- | --- | --- | --- |
| `rmcp` | `3.17.0` (`server`, `transport-io`) | Apache-2.0 | 官方 Rust MCP SDK，支持 `RequestContext.meta` 读取 `_meta` 会话 ID |
| `tokio` | `1.55.0` (`rt`, `io-std`, `macros`) | MIT | 仅在 `cuenib mcp` 构建单线程运行时；`cuenib hook` 纯同步运行 |
| `serde` | `1.0.230` (`derive`) | MIT OR Apache-2.0 | 标准序列化框架 |
| `serde_json` | `1.0.157` | MIT OR Apache-2.0 | JSON-RPC、Hook 协议与目录字节精确测量 |
| `serde-saphyr` | `3.1.0` (`serialize`, `deserialize`) | MIT OR Apache-2.0 | 受维护、panic-free 的 Serde YAML 1.2 解析器，替代已废弃的 `serde_yaml`/`serde_yml` |
| `sha2` | `0.11.3` | MIT OR Apache-2.0 | 文件原始字节指纹、参数摘要、项目标识与目录摘要 |
| `getrandom` | `0.4.4` (`std`) | MIT OR Apache-2.0 | 一次性绑定令牌与回收站批次随机数 |
| `windows-sys` | `0.101.0` | MIT OR Apache-2.0 | Win32 `LockFileEx`、`CreateFileW(FILE_SHARE_READ)`、`GetFinalPathNameByHandleW`、`GetFileInformationByHandle`、`SetFileInformationByHandle`、`MoveFileExW` |

## 2. 自动化门禁与集成测试矩阵

全部六项全检命令退出 0（零编译器 / Clippy / manifest 警告）：

1. `cargo fmt --all -- --check`：通过
2. `cargo check --locked --all-targets`：通过
3. `cargo clippy --locked --all-targets -- -D warnings`：通过
4. `cargo test --locked`：19 个集成测试全部通过
   - `tests/host.rs`（4 passed）：跨 cwd 空库、同进程双会话、缺失/伪造/错域/篡改/过期/重放绑定拒绝（`UNTRUSTED`）、直接与 `call_mcp_tool` 包装路径及不输出 `decision`
   - `tests/read.rs`（4 passed）：Git worktree/子目录共享、独立克隆/嵌套仓库/非仓库隔离、多根歧义回退全局、工作区切换拒绝旧域（`SCOPE_DENIED`）、未知根目录/未知版本（`ROOT_CONFLICT`）、中文/特殊路径/NTFS Junction/损坏 YAML/敏感内容/损坏 `.meta.json`
   - `tests/index.rs`（3 passed）：16 KiB 硬上限（含重转义字符）、13107/13108 精确 80% 警告阈值、`STALE_CURSOR`、两阶段完整分页与超长单条终止、10/50/100/500/1000 样本预算验证、`0→1→2→0` 生命周期去重、换区失效、投递中断恢复、`summaryStale`/`needsRead`
   - `tests/write.rs`（4 passed）：排他创建与大小写别名冲突（`EXISTS`）、完全相同内容去重（`unchanged`）、同名异内容（`NAME_CONFLICT`）、敏感内容拦截（`SENSITIVE_CONTENT`）、未读拒写（`PRECONDITION_REQUIRED`）、手工编辑合并与旧版本竞争（`CONFLICT`）、`FILE_SHARE_READ` 拦截外部直写与改名替换、硬链接拒绝（`UNSAFE_REPLACE`）、写后外部改写触发 `VERIFY_FAILED` 且不回滚、`.tx-*` 孤儿恢复
   - `tests/trash.rs`（2 passed）：同 ID 连续软遗忘生成不同 `trashId`、独立读取两版本原文、指定 `trashId` 恢复与重名 `EXISTS` 保留回收条目、通配符与空 `reason` 拒绝、合并先写后软删失败保留双方、永久清除指定回收条目、歧义域 `SCOPE_DENIED`、`PreToolUse` 不注入 `allow`/`force_ask`
   - `tests/roundtrip.rs`（2 passed）：Desktop→CLI（关联 worktree 子目录）共享读取、独立仓库隔离与旧域 `SCOPE_DENIED`、手改→合并→软遗忘→恢复闭环、模拟安装/升级/卸载保留用户数据、缺失 `bin/cuenib.exe` 或 `rules/AGENTS.md` 时验包脚本失败
5. `cargo build --release --locked`：通过（`target/release/cuenib.exe`，4,930,048 bytes）
6. `pwsh -File scripts/check-package.ps1`：通过
   - 中文 + 空格临时目录双入口烟测（5 工具齐全：`memory_list`、`memory_read`、`memory_write`、`memory_forget`、`memory_restore`）
   - `agy plugin validate <staged> --strict`：通过（`skills 0 · agents 0 · rules 1 · hooks 1 · mcpServers 1 · sidecars 0 · themes 0`，0 error / 0 warning）

## 3. Hook 性能基准（`scripts/measure-hook.ps1`）

环境：
- OS: `Microsoft Windows NT 10.0.26300.0`
- CPU: `13th Gen Intel(R) Core(TM) i7-13700H`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25)`
- Binary: `4945408` bytes
- 样本：20 条虚构记忆，每类 `n = 30` 次（独立临时主目录）

| Category | P50 (ms) | P95 (ms) | Avg UTF-8 B |
| --- | ---: | ---: | ---: |
| `cold-start (inv=0)` | 12.13 | 13.38 | 3070 |
| `unchanged (inv=0)` | 10.37 | 11.89 | 2 |
| `unchanged (inv=1)` | 10.47 | 12.92 | 2 |
| `incremental (inv=0)` | 18.32 | 23.69 | 3092.7 |

## 4. 候选包与运行库检查

- 发布归档：`dist/cuenib-windows-x64.zip`（不提交至 Git，随 GitHub Release `v0.1.0` 分发）
- SHA-256：`8783c9debb03cf12ce56c34effa8971e7104e9f77ab85ae15ca221a80fe9d5de`
- PE 导入 DLL：`api-ms-win-core-synch-l1-2-0.dll`, `kernel32.dll`, `ntdll.dll`, `bcryptprimitives.dll`, `KERNEL32.dll`, `VCRUNTIME140.dll`, `api-ms-win-crt-math-l1-1-0.dll`, `api-ms-win-crt-string-l1-1-0.dll`, `api-ms-win-crt-runtime-l1-1-0.dll`, `api-ms-win-crt-stdio-l1-1-0.dll`, `api-ms-win-crt-locale-l1-1-0.dll`, `api-ms-win-crt-heap-l1-1-0.dll`
- 结论：无 Node、Python 或 Rust 运行时依赖；目标 Windows 需系统常见的 VC++ 运行库（`VCRUNTIME140.dll`）。

## 5. 真实 AGY 宿主实机验收（2026-12-24）

安装路径：`%USERPROFILE%\.gemini\config\plugins\cuenib\`  
发现校验：
- `agy plugin validate --strict`：通过（`skills 0 · agents 0 · rules 1 · hooks 1 · mcpServers 1 · sidecars 0 · themes 0`，0 error / 0 warning）
- `agy plugin list --json`：`cuenib` 已启用（`rules: ["AGENTS.md"]`, `mcpServers: ["cuenib"]`, `hooks: ["cuenib"]`）
- Desktop `GetAllPlugins`：`cuenib` 已启用（`disabled: false`, `hooks: true`, `mcp: ["cuenib_cuenib"]`）

### 实机发现并修复的兼容缺陷

- **问题**：真实 AGY 宿主按 `<plugin>_<server>` 命名插件 MCP Server，因此 `call_mcp_tool` 传入 `ServerName: "cuenib_cuenib"`（而非 `"cuenib"`）。修复前首次 CLI 1.6.4 探针触发 `PreToolUse` 跳过签发绑定，MCP 返回 `{"code":"UNTRUSTED","message":"missing PreToolUse binding token"}`。
- **修复**：先在 `tests/host.rs` 新增 `ServerName: "cuenib_cuenib"` 与 `mcp_cuenib_cuenib_memory_list` 回归断言并确认失败，再修改 `src/hook.rs`（同时接受 `"cuenib"` 与 `"cuenib_cuenib"`）和 `src/host.rs`（优先剥离 `mcp_cuenib_cuenib_` / `cuenib_cuenib_` 前缀），重跑全部六项全检通过（19/19 集成测试）。
- **Windows 升级说明**：Desktop 常驻 MCP 进程时会锁定 `bin/cuenib.exe`；热替换需先重命名旧 EXE 再复制新版，重启 Desktop 或重开插件后可移除旧备份文件。

### 逐项实测结果

| 宿主 / 版本 | 启动方式 | 验收场景 | 实测结果 |
| --- | --- | --- | --- |
| AGY CLI `1.6.4` | `--no-server --model gemini-4-neon-low --dangerously-skip-permissions` | 首次 `memory_list` 探针（`repo-alpha`） | 通过（返回空目录，`cuenib.root.json` 初始化成功） |
| AGY CLI `1.6.4` | 同上 | 用例 A：写入 `pnpm` 纠错记忆（`repo-alpha`） | 通过（先 `memory_list` 去重，再 `memory_write` 落盘 `package-manager-pnpm.md`） |
| AGY CLI `1.6.4` | 同上 | 用例 B：关联工作树新会话（`repo-alpha-wt`） | 通过——**写入**已落盘；**曝光** `PreInvocation` 注入目录；**按需读取** Agent 主动 `memory_read`；**实际行动**首次回答直接使用 `pnpm install` / `pnpm add` / `pnpm run` |
| AGY CLI `1.6.4` | 同上 | 用例 C：跨项目隔离（`repo-beta`） | 通过（`memory_list` 为空，`memory_read` 返回 `NOT_FOUND`） |
| AGY CLI `1.6.4` | 同上 | 用例 D1：手工追加 `pnpm dlx` 后合并 `pnpm exec` | 通过（保留 `pnpm dlx`、合并 `pnpm exec` 并同步更新摘要） |
| AGY CLI `1.6.4` | 同上 | 用例 D2：软遗忘至 `.trash/` | 通过（移入 `.trash/package-manager-pnpm__1798120311-2d7f0b92.md`） |
| AGY CLI `1.6.4` | 同上 | 用例 D3：按 `trashId` 恢复 | 通过（查回收站→读记录→恢复回活动目录，354 B） |
| AGY CLI `1.6.4` | 无 `--dangerously-skip-permissions` | 用例 E1：默认无界面拒绝 | 通过（自动拒绝，`perm-deny-default.md` 未创建） |
| AGY CLI `1.6.4` | `--dangerously-skip-permissions --settings '{"permissions":{"deny":["mcp(cuenib_cuenib/memory_write)"]}}'` | 用例 E2：Turbo + 显式拒绝 | 通过（宿主拦截，`perm-deny-explicit-2.md` 未创建；注：早期误用 `:` 分隔未命中） |
| AGY CLI `1.6.4` | `-r <convId>` 续聊 | 用例 F：恢复会话显式重列 | 通过（`memory_list` 成功且对更新后的条目正确返回 `needsRead: true`） |
| AGY Desktop `44.9.1` | `ConversationService/CreateConversation`（`model: "flash"`） | Desktop 写入 `cuenib-live-e2e-sync`（`pnpm-desktop-v1`） | 通过（`memory_list` → `PreToolUse` 注入绑定 → `memory_write` 落盘） |
| AGY Desktop `44.9.1` ↔ CLI `1.6.4` | 同一本地 Git 仓库 | Desktop 写 → CLI 读并改 `pnpm-cli-v2` → Desktop 曝光并读 | 通过（CLI 读取 `pnpm-desktop-v1` 并更新为 `pnpm-cli-v2`；两个 Desktop 会话的 `PreInvocation` 均实时曝光最新摘要，第 2 个会话 `memory_read` 读到 `pnpm-cli-v2`） |
| AGY Desktop `44.9.1` | 人工交互权限弹窗 | 单次同意（`manual-approval-allow`） | 通过（用户选择允许后执行成功，返回 `status: "created"`，磁盘文件存在） |
| AGY Desktop `44.9.1` | 人工交互权限弹窗 | 单次拒绝（`manual-approval-deny`） | 通过（用户点击 No/拒绝后宿主拦截，返回 `user denied permission for mcp(cuenib_cuenib/memory_write)`，未进入 MCP，磁盘无 `manual-approval-deny.md`） |

## 6. 支持矩阵与待验证项

| 项目 | 状态 |
| --- | --- |
| Windows x64 MSVC 构建与双入口烟测（含中文/空格路径） | 已通过自动化验证 |
| AGY CLI 1.6.4 `agy plugin validate --strict` | 已通过（含安装目录校验） |
| 真实 AGY CLI 1.6.4 端到端实机验收（读写/隔离/合并/回收站/权限/续聊） | 已通过实机验收 |
| 真实 AGY Desktop 44.9.1 实机验收与 Desktop ↔ CLI 双向同步 | 已通过实机验收 |
| Desktop UI 人工交互权限弹窗（单次同意/单次拒绝） | 已通过实机人工交互验收 |
| 无 `VCRUNTIME140.dll` 的全新精简 Windows 容器启动验证 | **待验证** |

## 7. 已知限制

- **纯工具级授权无法区分参数**：部分宿主授权策略以工具名为粒度放行（例如统一允许 `memory_forget`），无法区分 `permanent=false`（软遗忘）与 `permanent=true`（永久删除）分别弹窗。插件不绕过宿主权限，也通过 `rules/AGENTS.md` 约束 Agent 仅在用户明确要求永久删除特定对象时才传 `permanent=true`。
- **同账户进程边界**：`PreToolUse` → MCP 一次性绑定防的是串会话、重放与 Hook 故障，不能防御拥有同一 Windows 账户完整文件权限的恶意进程。
- **文件锁范围**：`ScopeLock` 只协调插件自身进程；外部编辑器在 `guarded_update` 持有句柄期间被 `FILE_SHARE_READ` 拦截，在释放句柄后到二次校验之间的极短窗口内发生的外部改写会返回 `VERIFY_FAILED` 并保留外部内容。
