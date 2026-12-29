# Cuenib 跨宿主共享记忆库 Windows 验证记录

日期：`2026-12-27`
基线提交：`c47cb45`（`release: v0.3.2 support DeepSeek Harness 0.4.0-alpha.2 alongside alpha.1`）
性能与代码提交：`f305d88`、`fc2b4af`、`c5697ec`、`ea1f4d0`、`27c6f3f`、`64f355c`、`9d93e73`

## 1. 环境与工具版本

| 项目 | 版本 / 值 |
| --- | --- |
| OS | `Microsoft Windows NT 10.0.26300.0` |
| CPU | `13th Gen Intel(R) Core(TM) i7-13700H` |
| Power / Load | 电源方案 `高性能`（`8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c`），采样前 CPU 负载约 3%，电量 95%（接通电源） |
| Rust | `rustc 1.100.1 (20ddd0171 2026-11-25)` / `cargo 1.100.1` |
| Node.js | `v26.13.0` |
| PowerShell | `7.6.11` |
| AGY CLI | `%USERPROFILE%\AppData\Local\agy\bin\agy.exe` |
| DSH CLI | `%USERPROFILE%\AppData\Local\Programs\DeepSeek Harness\resources\runtime\cli\bin\dsh.cmd` |
| 包名 / 版本 | `cuenib v0.3.2`（未升版，未推送/打标签/发布） |

## 2. 隔离边界

- 所有 Rust/Node 测试、双包验包脚本与基准脚本均将子进程 `USERPROFILE` / `HOME` 重定向至独占临时目录，并设置无关 `DSH_HOME`。
- 双包验包均使用含中文与空格的临时目录。
- 仅使用合成记忆与夹具内链接目标，未读取、迁移、覆盖或删除个人 `~/.cuenib`、`~/.gemini/cuenib` 或 `~/.dsh/cuenib`。
- 临时对照 worktree（`c47cb45`）均建在 `%TEMP%` 下，并于 `finally` 中清理；`git worktree list` 仅保留 `C:/Programs/cuenib 9d93e73 [main]`。

## 3. 通用门禁结果（`9d93e73`）

| 命令 | 结果 | 关键证据 |
| --- | --- | --- |
| `cargo fmt --all -- --check` | PASS | 退出码 0 |
| `cargo check --locked --all-targets` | PASS | 退出码 0 |
| `cargo clippy --locked --all-targets -- -D warnings` | PASS | 退出码 0 |
| `cargo test --locked` | PASS | **60 passed, 0 failed**（`lib` 3、`dsh` 13、`host` 6、`index` 12、`read` 6、`roundtrip` 3、`storage` 4、`trash` 2、`write` 11，doc-tests 0） |
| `cargo build --locked` | PASS | Debug 构建成功（Node 测试前） |
| `cargo build --release --locked` | PASS | Release 构建成功（验包前） |
| `pwsh -File scripts/check-package.ps1` | PASS | 中文+空格路径双入口冒烟通过（5 工具）；`agy plugin validate --strict` 返回 `✔ Validation passed`（`skills 0 · agents 0 · rules 1 · hooks 1 · mcpServers 1 · sidecars 0 · themes 0`）；归档 `dist/cuenib-windows-x64.zip` SHA-256：`8d2938c4b9e56ada5349dd1b3b88c4023b2d038c27451760a42d276abdbd383f` |
| `pwsh -File scripts/check-dsh-package.ps1` | PASS | DSH 解压冒烟通过；归档 `dist/cuenib-dsh-windows-x64.zip` SHA-256：`9d896451e8078efcdada2bb01ff0a335273aefc0ec55c4633effbadffe8f90e6` |
| `node --test tests/dsh/*.test.mjs` | PASS | **19 passed, 0 failed, 0 skipped**（耗时 13646.26 ms） |

## 4. 锁竞争测试最大耗时

每项竞争测试单独计时（均远低于 10s 宿主超时上限）：

| 测试 | 耗时（ms） |
| --- | ---: |
| `write::busy_scope_never_commits` | 3482.28 |
| `write::busy_session_times_out` | 3474.86 |
| `dsh::dsh_busy_scope_never_commits` | 3449.79 |
| `dsh::concurrent_catalog_keeps_current_baseline` | 5065.26 |

最大单次竞争测试耗时：`5065.26 ms`（< 10000 ms）。

## 5. Hook 延迟基准测试（`measure-hook.ps1 -Iterations 100`）

说明：
- 20 条合成记忆，每轮预热后各类 100 次，共 3 轮，按每类 P50 / P95 各自三轮中位数对比。
- 实施前锁定上限（**未放宽**）：`cold-start (inv=0)` **16.41 / 22.76 ms**、`unchanged (inv=0)` **13.86 / 18.02 ms**、`unchanged (inv=1)` **13.77 / 19.50 ms**、`incremental (inv=0)` **49.23 / 80.45 ms**。

### 5.1 Step 0 未改原版基线（`c47cb45`，2026-12-27 凌晨测量）

| 场景 | R1 P50 / P95 | R2 P50 / P95 | R3 P50 / P95 | 三轮中位数 P50 / P95 | 锁定上限 P50 / P95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `cold-start (inv=0)` | 12.43 / 13.99 | 12.11 / 14.52 | 12.38 / 13.96 | 12.38 / 13.99 | 16.41 / 22.76 |
| `unchanged (inv=0)` | 10.62 / 11.69 | 10.32 / 11.52 | 10.43 / 11.76 | 10.43 / 11.69 | 13.86 / 18.02 |
| `unchanged (inv=1)` | 10.45 / 11.82 | 10.40 / 11.98 | 10.83 / 11.55 | 10.45 / 11.82 | 13.77 / 19.50 |
| `incremental (inv=0)` | 18.76 / 20.71 | 19.13 / 22.91 | 19.24 / 22.41 | 19.13 / 22.41 | 49.23 / 80.45 |

### 5.2 性能回归定位与修复

- 二分定位（`c47cb45` → `ea1f4d0`，`n=50` + 分段探针 `n=30`）确认 `cold-start` 跳变发生在 `fc2b4af`：`AfterStdout` 从 `2.83 ms` 升至 `9.42 ms`（`confirm_delivery` 在释放锁后立刻重开并重读刚写入的会话文件）。
- `9d93e73`（`perf(session): keep session lock across hook stdout flush`）引入 `LockedDelivery`，在 `stdout.flush()` 期间保持 `SessionLock` 与内存 `SessionState` 并精简会话状态默认字段，确认时直接落盘，消除二次打开/重读；同时保留“先持久化 `pending_delivery = true` 再输出 stdout”的崩溃恢复语义与公共 `plan_delivery` / `confirm_delivery` 接口。

### 5.3 成对分段探针（2026-12-27 13:02，同环境 `n=30`）

| 场景 | `c47cb45` ToStdout / AfterStdout / Total (ms) | `HEAD (9d93e73)` ToStdout / AfterStdout / Total (ms) | Total 差异 |
| --- | ---: | ---: | ---: |
| `cold` | 23.82 / 4.97 / 28.92 | 23.70 / **3.88** / **27.60** | **-1.32 ms（更快）** |
| `unch` | 22.64 / 1.97 / 24.53 | 23.29 / 2.02 / 25.72 | +1.19 ms（噪声范围） |
| `inc` | 37.36 / 11.79 / 48.49 | 28.56 / **4.13** / **32.83** | **-15.66 ms（更快）** |

### 5.4 同环境 3 轮交错成对复测（2026-12-27 13:06，`n=100`）

| 场景 | `c47cb45` R1 | `c47cb45` R2 | `c47cb45` R3 | `c47cb45` 中位数 | `HEAD (9d93e73)` R1 | `HEAD (9d93e73)` R2 | `HEAD (9d93e73)` R3 | `HEAD` 中位数 | 对比 `c47cb45` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `cold-start (inv=0)` | 15.94 / 22.67 | 29.42 / 33.71 | 30.88 / 34.54 | 29.42 / 33.71 | 27.51 / 30.63 | 26.90 / 30.46 | 28.59 / 31.41 | **27.51 / 30.63** | -1.91 / -3.08 ms |
| `unchanged (inv=0)` | 15.14 / 20.47 | 24.89 / 28.71 | 24.99 / 33.27 | 24.89 / 28.71 | 22.53 / 23.89 | 23.47 / 29.66 | 23.99 / 34.97 | **23.47 / 29.66** | -1.42 / +0.95 ms |
| `unchanged (inv=1)` | 16.02 / 26.93 | 24.96 / 29.37 | 25.30 / 29.01 | 24.96 / 29.01 | 23.59 / 31.89 | 24.44 / 32.79 | 25.09 / 33.20 | **24.44 / 32.79** | -0.52 / +3.78 ms |
| `incremental (inv=0)` | 46.77 / 54.65 | 44.55 / 59.27 | 43.58 / 55.01 | 44.55 / 55.01 | 32.24 / 37.83 | 32.85 / 41.80 | 32.86 / 41.17 | **32.85 / 41.17** | -11.70 / -13.84 ms |

结论：
- 2026-12-27 午间本机进程启动基线整体上移约 +12 ms（未改原版 `c47cb45` 本身同样超出凌晨锁定上限 `16.41/22.76`、`13.86/18.02`、`13.77/19.50`），因此按计划规则**不放宽锁定上限**，并如实记录环境基线漂移。
- 在同一环境交错成对测量下，`HEAD (9d93e73)` 在全部 4 类 P50 上均优于未改原版 `c47cb45`，其中 `cold-start` 快 1.91 ms（P95 快 3.08 ms），`incremental` 快 11.70 ms（P95 快 13.84 ms）。

## 6. 人工升级与规范验证

- 自动化测试 `manual_copy_requires_valid_marker` 覆盖完整复制单库、先初始化后复制以及缺失根标记时返回 `ROOT_CONFLICT` 且不改动目录内容。
- `both_hosts_publish_one_root`、`legacy_libraries_are_untouched`、`unsafe_link_never_reaches_target`、`same_session_is_not_shared_authority`、`cross_host_lifecycle` 与 `concurrent_catalog_keeps_current_baseline` 均通过。
- 文档、双语 `README`、`CHANGELOG.md`、`AGENTS.md`、`CONTRIBUTING.md`、`SECURITY.md`、`docs/acceptance.md`、历史规格顶部替代说明、双端规则与 DSH 语言包已同步至 `~/.cuenib/` 约定。

## 7. 未验证范围

本自动化会话未在独立 Windows 测试账户中执行以下真实宿主交互式验收（不用替身冒充实机结论）：

- 真实 **AGY Desktop / CLI** 与 **DeepSeek Harness `0.4.0-alpha.1` / `0.4.0-alpha.2`** 打开同一测试仓库时的模型侧工具发现、实际读写采纳、下一轮增量可见性与并行延迟。
- 真实宿主 GUI/CLI 的权限审批弹窗与拒绝路径。
- 真实宿主中停用、升级、卸载插件前后知识目录、根标记与回收内容的保留检查。
