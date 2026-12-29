# Cuenib 跨宿主共享记忆库与文档同步实施计划

- **状态**：已实施并随 v0.3.3 发布（2026-12-27）；验证见[共享记忆库验证记录](../validation/2026-12-27-shared-memory-windows.md)。

> **致执行代理 / 工程师**　批准后本计划只读。使用宿主任务列表或会话记录进度。按依赖和 Execution Mode 实施，遵守 Global Constraints 与 Interfaces。实际输出偏离 Expected 时先排障。交付前用当前版本复验，分别报告通过、失败和未测原因。批准计划后仍须另行收到实施指令。

**Goal**　AGY Desktop/CLI 和 DSH 在同一 Windows 用户、同一规范化工作区内共享 v2 知识，独立验证每次调用。用真实进程证明跨宿主修改可见、旧读证明不能越权、锁竞争不会造成误删提示。

**Architecture**　先在现有分库路径上完成有界等待、投递确认和读写一致性，再把宿主运行态、知识根、文件工具守卫和测试夹具一起切换。沿用 Rust 五工具内核及 DSH 原生适配器。最后用两套协议操作同一临时库，核对安装包、升级说明和性能。

**Tech Stack**　Windows x64、NTFS、Rust Stable（Edition 2024，最低 1.89）、windows-sys 0.101.0、rmcp 3.17.0、PowerShell 7、Node.js 26.13.0（与 CI 一致）、DSH 0.4.0-alpha.1 / alpha.2。

**Spec**　[已批准规格，方案 A](../specs/2026-12-26-cuenib-shared-memory-design.md)。实施和终审逐项核对第 5、6、7 节。第 6.1 节仅提供 v0.3.2 基线与可行性实验。

## Execution Mode

实施已完成；本节保留原规划约定。

## Global Constraints

- 保留单二进制 `cuenib.exe`、`hook` / `mcp` / `dsh`、五工具业务参数、v2 Markdown 与根标记、名称即 ID、项目完整路径键、回收站 `trashId`、16 KiB 目录、按需读取及长任务提醒。不新增依赖、进程服务、数据库、迁移命令、宿主过滤字段或桌面管理器。
- 只信任宿主绑定的会话、工作区和调用。AGY 逐请求绑定、DSH Cordis `exec.token` 与一次性票据、审批、敏感内容检查、跨项目拒绝、不可自动重放等行为不变。不得返回 `allow` 或 `force_ask`。共享的是知识，运行态按宿主分目录，不能承诺同一用户下的系统级隔离。
- 自动化所有子进程重定向 `USERPROFILE` / `HOME` 到独占临时目录，另置无关 `DSH_HOME`。只用合成内容和隔离测试账户。禁止读取、迁移、覆盖或删除个人库。负例的链接目标也须位于夹具内。使用真实 NTFS、Win32 锁和二进制，仅模拟宿主事件与审批。
- 每个行为单独写测试、复现、最小实现、复跑。下文断言中的 `result` 等变量指已解包的协议值，夹具沿用 `tests/common/mod.rs` 和 `tests/dsh.rs`。进程竞争用信号同步、外层超时及退出清理，不靠固定睡眠猜测是否获得锁。纯重构与已满足的兼容项先记录绿色基线。
- 实施前核对 `git status --short`、`git diff`、`git diff --cached`。先在未改代码上跑下列通用门禁及三轮 `pwsh -File scripts/measure-hook.ps1 -Iterations 100`。每个 Step 5 示例中的文件仅在实际修改时暂存。提交前复核完整差异、执行通用门禁，只暂存本任务改动。混有用户改动时逐块核对，不夹带未跟踪的规格、计划或产物。不推送、打标签、发布或安装到个人环境。沿用 MITNC-1.0“源码可见”及第三方署名。
- 所有命令在仓库根目录执行，任一非零退出均先排障。Node 测试前重新构建 Debug，验包前重新构建 Release。AGY CLI 缺失导致的严格校验跳过单列为未验证。

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cargo build --release --locked
pwsh -File scripts/check-package.ps1
pwsh -File scripts/check-dsh-package.ps1
node --test tests/dsh/*.test.mjs
```

### 性能验收（实施前固定）

沿用规格第 6.1 节的同机 Release、20 条合成记忆、每轮预热后各类 100 次，共三轮。先复验原版，Task 4 只改变脚本里的库路径，Task 6 同法复测。按每类 P50、P95 各自的三轮中位数比较。建议容差取基线三轮极差向上取整到毫秒，最低 2 ms，批准计划时锁定。每个指标单独判定，等于上限通过，超出即定位并复测，不以平均数抵消。

| 场景 | 基线 P50 / P95（ms） | 允许增加（ms） | 上限 P50 / P95（ms） |
| --- | ---: | ---: | ---: |
| 新会话 | 14.41 / 20.76 | 2 / 2 | 16.41 / 22.76 |
| 无变化 inv=0 | 11.86 / 16.02 | 2 / 2 | 13.86 / 18.02 |
| 无变化 inv=1 | 11.77 / 16.50 | 2 / 3 | 13.77 / 19.50 |
| 单条增量 | 27.23 / 59.45 | 22 / 21 | 49.23 / 80.45 |

增量波动最大，必须保留原始各轮数据。更换设备或原版复测已越界时，先排查负载，在相同环境成对测量并记录差异，不擅自放宽上限。竞争时另测进程最大耗时。

## Review Focus

1. 两进程争建根或项目、发布中断、目录被链接替换时，保留未知内容，不把半成品视为合法项目（Task 1、4）。
2. 单锁都未超时但总预算耗尽，或消息已输出才拿不到确认锁，不能二次输出、确认错误批次或阻断下一轮（Task 1、2）。
3. 扫描释放读锁后另一进程完成改名或写入，旧快照不得覆盖缓存、复活已删条目或丢失手改告警（Task 3、5）。
4. 相同会话 ID、相同工作区及相同参数下，两端不可互借凭据、已读证明、投递或提醒状态。合法读后换项目也不得沿用旧引用（Task 4、5）。
5. 旧库冲突、未决事务、同名异文、同批次回收记录，禁止目录覆盖或静默丢弃。验证副本及原件清单（Task 6）。

### 文件职责与依赖

| 范围 | 职责 | 任务 |
| --- | --- | --- |
| `src/windows.rs`、`src/scope.rs` | 内核锁、句柄安全、项目发布 | 1、3、4 |
| `src/hook.rs`、`src/mcp.rs`、`src/dsh.rs`、`src/session.rs` | 请求起点、自动投递、确认 | 1、2、3、4 |
| `src/catalog.rs`、`src/store.rs`、`src/operations.rs`、`src/contracts.rs` | 一致读取、缓存、工具结果 | 3、4 |
| `src/host.rs`、`src/dsh_ticket.rs`、`plugin/dsh/` | 身份、运行态、票据、文件守卫与宿主消息 | 2、4 |
| `tests/`、`scripts/`、双语文档及插件规则 | 各切片回归、跨端验收、迁移与包装 | 1–6 |

依赖为 1 → 2 → 3 → 4 → 5 → 6。任务 1–3 保留旧根便于独立回归。任务 4 一次切换所有路径消费者，避免双写或无保护的过渡版本。

---

### Task 1　限制单锁及整次请求的等待时间

**Depends On**　None

**Files**　Modify `src/windows.rs`（ScopeLock、SessionLock）、`src/scope.rs`（project_dir）、`src/store.rs`（加锁后复核）、`src/hook.rs`、`src/dsh.rs`（run）、`src/mcp.rs`（dispatch）。Test `tests/write.rs`、`tests/dsh.rs`，共享夹具放 `tests/common/mod.rs`。

**Interfaces**

- Consumes　`crate::scope::project_dir(root: &Path, path: &str, create: bool) -> Result<PathBuf>`，`crate::windows::move_exclusive(source: &Path, target: &Path) -> Result<()>`。
- Produces　保留 `ScopeLock::acquire(scope_dir: &Path) -> Result<Self>` 和 `SessionLock::acquire(root: &Path, session_id: &str) -> Result<Self>`。在 `crate::windows` 增加 `pub(crate) fn with_lock_budget<T>(run: impl FnOnce() -> T) -> T`，同步请求内共享截止时间。

**Step 1 — 测试**　`busy_scope_never_commits`、`busy_session_times_out` 分别持有真实域锁、会话锁，调用已经正常授权的更新，断言 `assert_eq!(err["code"], "IO_ERROR")`、`assert_eq!(after, before)`，锁占满时等待达到 3 秒且进程在 10 秒内退出。解锁后用新凭据重试。对同一 MCP 进程再发请求，验证预算重置。`project_publish_race` 同项目不同 ID 同时首写，两个条目可读且只有一份正确的项目标记。

**Step 2 — 复现**　`cargo test --locked --test write --test dsh`。旧阻塞锁在外部看门狗期限内无法返回超时码。超时后务必解除夹具锁并回收进程。

**Step 3 — 实施**　同步入口用单调时钟记录 8 秒截止时间，仅在同步调用栈内作用，嵌套取已有期限，退出恢复，不跨 await 或多个 MCP 请求。用 `LOCKFILE_FAIL_IMMEDIATELY` 加有上限的退避，只重试锁冲突，单次最多等待剩余预算与 3000 ms 的较小者。到期前后检查剩余时间，失败关闭句柄。锁序为会话在前，域在后。项目首次创建在父锁内重检、暂存并独占发布，释放父锁后再取项目锁并复核归属。提交后核验不因预算耗尽而取消。

**Step 4 — 验证**　复跑 Step 2，预期全部通过。另测剩余预算 0、1、2999、3000、3001 ms 分别允许等待 0、1、2999、3000、3000 ms，使用确定性的时长计算测试，避免毫秒级墙钟断言。

**Step 5 — 提交**

```powershell
git add -- src/windows.rs src/scope.rs src/store.rs src/hook.rs src/dsh.rs src/mcp.rs tests/common/mod.rs tests/write.rs tests/dsh.rs
git commit -m "fix(storage): bound lock waits per request"
```

### Task 2　分阶段处理投递失败和迟到确认

**Depends On**　Task 1

**Files**　Modify `src/hook.rs`（run、handle_pre_invocation）、`src/session.rs`（PendingDelivery、plan_agy_delivery、confirm_delivery、DSH 对应函数）、`src/host.rs`（SessionState）、`src/dsh.rs`（plan / confirm）、`plugin/dsh/delivery.mjs`。Test `tests/index.rs`、`tests/dsh.rs`、`tests/dsh/delivery.test.mjs`。

**Interfaces**

- Consumes　Task 1 的 `SessionLock::acquire(root: &Path, session_id: &str) -> Result<Self>`，`crate::host::try_save_session_state(root: &Path, session_id: &str, state: &SessionState) -> bool`。
- Produces　保持 `crate::session::confirm_delivery(session_id: &str, pending: &PendingDelivery) -> Result<()>`，为 AGY 的 `PendingDelivery` 增加 `delivery_id: String`，复用会话中的 `pending_delivery_id`。DSH v1 的 `messageId`、`deliveryId`、`accepted` 不变。

**Step 1 — 测试**　`busy_plan_preserves_delivery` 先确认非空目录，持有会话锁再触发有效检查。AGY exit 0，`assert!(msg.starts_with("Cuenib 记忆目录暂不可用（IO_ERROR）"))`，无目录 JSON，DSH 适配层同样只注入提示。比较前后已确认摘要和条目映射，解锁再发可见变更。PostToolUse 返回 `{}`。`late_confirm_cannot_replace_newer_delivery` 先后规划两批，延迟第一批确认，在中间完成读取，断言第二批和已读版本保留，DSH 旧确认 `assert_eq!(reply["accepted"], false)`。

**Step 2 — 复现**　`cargo test --locked --test index --test dsh`，`cargo build --locked`，`node --test tests/dsh/delivery.test.mjs`。重点观察 AGY 旧确认无批次匹配、输出前错误退出。

**Step 3 — 实施**　先落盘待发批次再输出。扫描、规划或写待发失败时保留上次已确认基线，AGY 用 `injectSteps[0].systemMessage.systemMessage`，DSH 在适配层处理 plan 异常。保留 ROOT_CONFLICT 降级。stdout 刷新或 DSH 消息提交后确认失败不得追加提示，不清 pending。确认锁内重载，核对批次、会话、域和 DSH 消息标识，仅合并投递字段。旧状态无匹配证明时重列。保持清单提醒与已读字段独立。

**Step 4 — 验证**　复跑 Step 2。对 AGY 在规划与确认之间用真实锁阻塞确认，可通过模块内调用既有规划、确认函数确定时序，另用进程确认 stdout 只有一个 JSON。DSH 在独立 confirm 请求前持锁。预期两端下一轮可重投，已提交消息不补发错误提示。

**Step 5 — 提交**

```powershell
git add -- src/hook.rs src/session.rs src/host.rs src/dsh.rs plugin/dsh/delivery.mjs tests/index.rs tests/dsh.rs tests/dsh/delivery.test.mjs
git commit -m "fix(delivery): preserve confirmed catalogs on timeout"
```

### Task 3　让扫描、单条读取与缓存更新使用同一作用域锁

**Depends On**　Task 2

**Files**　Modify `src/windows.rs`（ScopeLock）、`src/catalog.rs`（scan_with_diagnostics、read_inner、load_meta_cache、save_meta_cache）、`src/store.rs`（write、forget、restore 与缓存辅助函数）、`src/contracts.rs`、`src/operations.rs`（execute）、`src/hook.rs`、`src/dsh.rs`（自动扫描入口）。Test `tests/read.rs`、`tests/index.rs`、`tests/write.rs`、`tests/trash.rs`、`tests/dsh.rs`。

**Interfaces**

- Consumes　`ScopeLock::acquire(scope_dir: &Path) -> Result<Self>`、`crate::windows::read_instance(path: &Path) -> Result<(Vec<u8>, String)>` 及 Task 2 的输出前 IO_ERROR 处理。
- Produces　`ScopeLock::shared(dir: &Path) -> Result<Option<Self>>`（目录已存在，None 仅限确认只读且无锁文件），`ScopeLock::try_exclusive(dir: &Path) -> Result<Option<Self>>`（忙或无预算立即跳过）。保留 `crate::catalog::scan_with_diagnostics(ctx: &Context, trash: bool) -> Result<ScanResult>`、`read_inner(ctx: &Context, item: &MemoryRef, trash: bool) -> Result<Record>`，新增 `crate::catalog::scan_for_delivery(ctx: &Context) -> Result<ScanResult>`，两者共享扫描逻辑。改为 `save_meta_cache(dir: &Path, cache: &MetaCache) -> Result<()>`。
- 结果兼容契约　列表使用既有 diagnostics。单读、写、遗忘及恢复的成功 JSON 仅在降级时增加可选 `warnings: string[]`，用 `UNLOCKED_READ`、`META_UNAVAILABLE`、`META_NOT_SYNCED` 前缀及可读说明。明确警告已提交的正文操作无需重试。不得写进 Markdown、目录条目或改变工具输入。恢复结果仍为扁平 Entry，告警随本次操作返回。

**Step 1 — 测试**

- `reader_does_not_publish_partial_catalog` 先确认两域目录，持项目排他锁，显式 list/read 返回 `IO_ERROR`，两端自动投递沿用 Task 2 提示，已确认映射不变。持共享锁时第二个读者成功，写者超时。全局、项目、会话锁分阶段竞争，保证总等待需求超过 8 秒。AGY 以全局、项目、规划的顺序等待，前两把分别在开始等待后约 2.8 秒释放，最后一把保持至进程退出。从启动到退出 `assert!(elapsed < Duration::from_secs(10))`，观察到超时提示且无 removed。
- `readonly_never_bypasses_busy_lock` 用临时 ACL 限制域内创建，保留运行态可写。已有可读锁仍可共享读，无锁时显式结果带 `UNLOCKED_READ`，自动检查降级。已有锁不可打开时拒绝读取。不存在的域列表为空、单读 `NOT_FOUND`，检查目录未创建。恢复 ACL 后再清理。
- `steady_scan_never_rewrites_meta` 预建基线，持其他读锁，重复扫描，核对缓存文件实例、字节、最后写入时间不变。释放读锁与重取排他锁之间插入另一进程更新和删除，最终新条目仍在、已删项未复活。可在模块测试中以显式分开的扫描和合并调用控制交错，不向生产入口增加测试开关。
- `committed_body_survives_meta_failure` 禁止替换缓存但允许写正文。核对磁盘仅一次更新、成功结果带 `META_NOT_SYNCED`、原基线仍在。另测基线缺失、损坏、暂不可读、外部只改正文、还原和摘要改变。区分 `assert_eq!(entry["summaryStale"], true)` 与成功插件写后的 false。

**Step 2 — 复现**　`cargo test --locked --test read --test index --test write --test trash --test dsh`。旧扫描绕过排他锁、稳态重写缓存、保存失败无告警。先确认失败来自对应行为。

**Step 3 — 实施**　活动与回收条目共用域根的锁，逐域释放。先验证锁路径和打开的句柄，既有锁优先只读打开。已存在目录在加锁后再判断条目或回收目录是否存在。共享锁内只取一致快照，释放后在已有会话锁内保存读取版本和实例，禁止重复获取同一会话锁。自动检查遇无法保证完整性的扫描返回 IO_ERROR，不把被跳过的文件计为移除。显式列表保留原有损坏文件诊断。

缓存命中或仅正文不同且摘要相同时不写。新增、移除、摘要改变时释放共享锁，非阻塞取排他锁，重读最新缓存与候选文件后逐项决定，读取失败不得当成删除。写路径沿用已有排他锁，禁止二次加锁。缓存用独占临时文件和安全替换，不能读取的旧缓存不覆盖。区分可重建的未知基线和确知手改。业务提交后返回缓存警告，保留 `VERIFY_FAILED`、事务恢复及版本和实例双检。回归同字节替换导致实例变化时的 `CONFLICT`，以及校验失败时不回滚并保留可恢复原件。

**Step 4 — 验证**　复跑 Step 2 及 `cargo test --locked --lib`。核对解锁后自动投递恢复，两端无假删除。稳定读取不取排他锁，缓存刷新跳过后下一次可补齐。

**Step 5 — 提交**

```powershell
git add -- src/windows.rs src/catalog.rs src/store.rs src/contracts.rs src/operations.rs src/hook.rs src/dsh.rs tests/read.rs tests/index.rs tests/write.rs tests/trash.rs tests/dsh.rs
git commit -m "fix(catalog): synchronize reads and merge cache under lock"
```

### Task 4　同时切换共享根、运行态和双端写入守卫

**Depends On**　Task 3

**Files**　Modify `src/host.rs`（current_host、cuenib_root、ensure_root_initialized、绑定及会话路径）、`src/dsh_ticket.rs`、`src/windows.rs`（SessionLock、安全句柄、事务恢复）、`src/scope.rs`、`src/catalog.rs`、`src/store.rs`（缺失目录与关键文件）、`src/hook.rs`（check_direct_cuenib_write）、`src/dsh.rs`、`plugin/dsh/index.mjs`（isDirectCuenibWrite）、`scripts/measure-hook.ps1`、`README.md`、`README.en.md`、`CHANGELOG.md`。Test `tests/common/mod.rs`、`tests/host.rs`、`tests/storage.rs`、`tests/dsh.rs`、`tests/index.rs`、`tests/dsh/fixture.mjs`、`tests/dsh/delivery.test.mjs`。

**Interfaces**

- Consumes　Task 3 的 `crate::catalog::scan_for_delivery(ctx: &Context) -> Result<ScanResult>` 和读写锁，`crate::windows::move_exclusive(source: &Path, target: &Path) -> Result<()>`。
- Produces　保留 `crate::host::cuenib_root() -> Result<PathBuf>`、`ensure_root_initialized() -> Result<PathBuf>`、`current_host() -> HostKind`。增加 `crate::host::runtime_dir(root: &Path) -> PathBuf`，只从进程身份推导路径，使用前校验。保留 `tests/common/mod.rs` 的 `Fixture::root_dir(&self) -> PathBuf`，返回夹具主目录下的 `.cuenib`。

**Step 1 — 测试**

- `both_hosts_publish_one_root` 用 AGY Hook 和 DSH plan 并发冷启动，覆盖根不存在和已有空根，然后两端同时首次写同一项目的不同条目。核对唯一合法 v2 标记、项目归属和两份独立运行态。用隔离子进程分别中断发布前、发布后，验证重启恢复，非空无标记、损坏、v1、未知版本均 `ROOT_CONFLICT` 且原件逐字节不变。含未知字段的合法 v2 仍可使用。
- `legacy_libraries_are_untouched` 旧两库及顶层旧 runtime 放哨兵，使用不同 `DSH_HOME`、同名会话、缺省 USERPROFILE 回退 HOME。断言新库无旧条目、旧文件清单和内容未变，凭据只在对应宿主目录。DSH schema 查询无建库副作用。
- `unsafe_link_never_reaches_target` 按规格 5.1 遍历根、内部目录联接及关键文件硬链接，覆盖锁、凭据、会话、缓存、回收元数据和事务。根拒绝 `ROOT_CONFLICT`，域内按读写入口断言 `SCOPE_DENIED` 或 `UNSAFE_REPLACE`，目标哨兵不变。只有用户主目录本身为合法联接时可读写。
- `both_guards_cover_shared_runtime` 在两端覆盖绝对、相对、大小写、波浪号、补丁多目标和改名目标。知识及两端 runtime 均拒绝，AGY `decision == "deny"`，DSH `kind === 'deny'`。相邻同前缀目录、两个旧目录、只读与 Shell 不触发本守卫。不得降低原有宿主授权要求。

**Step 2 — 复现**　`cargo test --locked --test host --test storage --test dsh --test index`，`cargo build --locked`，`node --test tests/dsh/delivery.test.mjs`。确认失败源于旧根、旧分库断言或守卫路径。替换旧 `isolated_list` 中的分库预期时保留工作区隔离和冒用票据反例。

**Step 3 — 实施**　让 AGY 首次取身份时实际锁定 OnceLock，DSH 在首次存储操作前锁定。删除 other_host_root、paths_overlap 和旧根探测。新根只取 USERPROFILE，空值回退 HOME。按规格 5.1 在根外同父目录独占写入并刷新临时标记，复查根，再禁止替换地发布。竞争失败重读合法赢家，不清理他人的临时文件。读已有合法根不补建缺失域，写入时按需安全创建父目录。逐层校验并核对最终句柄，覆盖凭据认领、过期清理和事务恢复。

绑定、票据、会话 JSON 和会话锁统一经 runtime_dir 路由至 `runtime/agy/{bindings,sessions}`、`runtime/dsh/{dsh-tickets,sessions}`。同步两端守卫及拒绝文案、Rust 与 Node 夹具、基准脚本。同步 README 双语版与 CHANGELOG 的现行根、隔离范围和升级警告，Task 6 补全操作演练。不得保留双库回退。

**Step 4 — 验证**　运行通用门禁。两种协议看到同一条合成记忆，宿主状态互不覆盖，旧库唯有显式迁移演练使用。查找遗留路径时区分负例、迁移说明与实际生产访问。

**Step 5 — 提交**

```powershell
git add -- src/host.rs src/dsh_ticket.rs src/windows.rs src/scope.rs src/catalog.rs src/store.rs src/hook.rs src/dsh.rs plugin/dsh/index.mjs scripts/measure-hook.ps1
git add -- tests/common/mod.rs tests/host.rs tests/storage.rs tests/dsh.rs tests/index.rs tests/dsh/fixture.mjs tests/dsh/delivery.test.mjs README.md README.en.md CHANGELOG.md
git commit -m "feat(storage): share v2 knowledge and isolate host runtime"
```

### Task 5　验证跨宿主生命周期、授权与高频并发

**Depends On**　Task 4

**Files**　Test `tests/dsh.rs`（复用 issue_and_invoke、dsh_call 和 common::Fixture）、`tests/roundtrip.rs`、`tests/dsh/delivery.test.mjs`。仅在定位到缺陷后回到对应任务修复并复验，不另建测试专用生产接口。

**Interfaces**

- Consumes　`Fixture::call_bound(&mut self, session: &str, workspace_paths: &[PathBuf], tool: &str, args: Value) -> Value`、`issue_and_invoke(home: &Path, scope: Value, call_id: &str, tool: &str, args: Value) -> Value`、`dsh_call(home: &Path, dsh_home: Option<&Path>, req: &Value) -> Value`、Task 4 的 `Fixture::root_dir(&self) -> PathBuf`。
- Produces　无新增生产接口。通过真实 Hook → MCP 及 DSH issue → invoke、plan → confirm 固化双向回归。

**Step 1 — 测试**

- `same_session_is_not_shared_authority` 同 home、项目 A、同会话串。AGY 写入并单读，DSH 可见名称摘要但不含正文字面量，未读更新 `assert_eq!(err["code"], "PRECONDITION_REQUIRED")`。交换票据与绑定均 `UNTRUSTED`，原宿主仍可消费自己的未使用凭据且只成功一次。触发一端任务提醒、确认目录，不影响另一端首次投递、提醒或锁获取。
- `cross_host_lifecycle` 两方向分别执行。新会话取得相同 revision 和正文。每步先确认目录再操作。同 ID 更新后另一端 `needsRead=true`、旧 base 返回 `CONFLICT`，重读后合并成功。改为全新 ID 后，旧 ID 读取 `NOT_FOUND`，新 ID 未读写被拒。软遗忘、按 trashId 读取再恢复，逐步核对活动与回收列表、复原 ID 及实例失效。独立项目 B 看不到 A，只能看到共享 global。大目录分页 `assert!(rendered_bytes <= 16 * 1024)`。
- `concurrent_catalog_keeps_current_baseline` 先让两端读同一版本，同时提交不同正文，断言成功数 1，另一端 `CONFLICT`。再由一端连续 100 轮创建、更新、改名，另一端同步循环扫描、读取稳定 ID。要求确有时间重叠、诊断为空、无 `CORRUPT_FILE`，改名 ID 消失后的合法 NOT_FOUND 单独计。每轮稳定点解析缓存，最终条目集合、版本与实际落盘一致。两端检查插件只改正文不误报、外部只改正文均报告过期，确认后再测试下一轮。

**Step 2 — 对照**　`cargo test --locked --test dsh --test roundtrip`。这些是组合验收，前序实现正确时首轮可以通过。用未读会话、不同项目、陈旧版本作负对照，禁止把任意错误当作预期拒绝。

**Step 3 — 实施**　复用真实子进程和已有夹具，区分 MCP 错误与 DSH 协议信封。记录每个并发阶段、成功次数及错误码，不记录凭据或正文。把失败缩减为可重复的最小场景再修复。

**Step 4 — 验证**　复跑 Step 2 和 `cargo test --locked --test dsh concurrent_catalog_keeps_current_baseline -- --exact`（顶层测试，确认实际运行 1 项），随后 `cargo build --locked`、`node --test tests/dsh/*.test.mjs`。预期目录、权限与落盘断言均通过，取消、迟到确认、长任务和工具拒绝无回归。

**Step 5 — 提交**

```powershell
git add -- tests/dsh.rs tests/roundtrip.rs tests/dsh/delivery.test.mjs
git commit -m "test(memory): cover cross-host conflicts and catalog delivery"
```

### Task 6　演练升级、同步规则与文档、复验双包

**Depends On**　Task 5

**Files**　Modify 下方 Step 5 列出的活文档、插件文案和历史文档顶部。Test `tests/storage.rs`、`tests/dsh.rs`，复用 `scripts/check-package.ps1`、`scripts/check-dsh-package.ps1`、`scripts/measure-hook.ps1`。Create 仅在有实测内容时新增 `docs/validation/YYYY-MM-DD-shared-memory-windows.md`，日期取实测日。

**Interfaces**

- Consumes　Task 4 的 v2 目录结构及 Task 5 两个宿主协议。沿用现有打包命令及 `pwsh -File scripts/measure-hook.ps1 -Iterations 100`。
- Produces　无新增工具、迁移程序或版本发布。两份现有 Windows 安装包通过隔离验包，交付可复验的升级说明和验证记录。

**Step 1 — 演练**　`manual_copy_requires_valid_marker` 在临时环境分别完整复制单库和先初始化后复制。只复制知识目录缺标记时 `assert_eq!(err["code"], "ROOT_CONFLICT")` 且目录清单和字节不变。两种合法路径都需两端读取、更新、恢复成功，旧源未变。另按规格 5.5 人工合并两份副本，列出每域条目与回收清单，比较合并前后实际条目、基线、归属和备份。检查负例是否按说明停下，不能把人工判定声称为产品自动拒绝。

**Step 2 — 核对缺口**　`cargo test --locked --test storage --test dsh`，`rg -n --hidden -g '!**/.git/**' '\.gemini/cuenib|\.dsh/cuenib|独立记忆库|separate memory' AGENTS.md README.md README.en.md CONTRIBUTING.md SECURITY.md CHANGELOG.md plugin`。分类记录旧用法、迁移指引和历史引用，避免全局替换。

**Step 3 — 同步**

- 两版 README 与 CHANGELOG 说明关闭全部宿主、完整备份、检查 v2 与链接、保留合法目标标记、单库两条路径。双库在副本上按域核对规范化项目路径和 `.workspace.json`，同名异文人工取舍，保留对应 `.meta.json` 基线，按 trashId 连同 `.trash-meta.json` 合并。归属不同、未决事务或同批次冲突停止，排除 runtime、锁和临时文件。核对后启用，旧版后续写入不同步。回退时停用新版并保留现场，禁止反向覆盖旧库。
- 两版 README 均建议优先通过 Agent 同步维护名称、摘要和正文。双端规则要求优先记录通用知识，专属技巧在摘要标明“仅 AGY”或“仅 DSH”。两种 locale 与报错指向新根。AGENTS 和 CONTRIBUTING 采用双端检查命令。SECURITY 说明可信会话、规范化工作区、不可伪造调用来源、每宿主独立运行态、Shell 边界与安全报告渠道。无可信来源的未来宿主不能直接写库。
- CHANGELOG 用未发布区。保留三份历史规格正文，只加取代导航。`docs/acceptance.md` 顶部标明 v0.1.0 归档并链接最新实测记录。其他历史规格、计划及验证记录不改。跟随批准规格更新现行维护约定，保留许可与署名。

**Step 4 — 交付验收**

1. 复跑通用门禁与 Step 2。检查现行文档链接、双语命令及隔离路径。双包使用含中文及空格的临时目录，检查 AGY `plugin validate --strict` 实际成功、DSH 清单与两个支持版本、工具发现和禁用行为。命令退出 0 但显示 SKIP 的项目不能记为通过。
2. 运行三次 `pwsh -File scripts/measure-hook.ps1 -Iterations 100`，确认脚本使用的 20 条合成数据在新根被正确扫描，记录四类数据与上限比较，另报竞争场景最大耗时。核对构建、设备和基准脚本差异。
3. 在独立 Windows 测试账户以真实 AGY Desktop、CLI 和两个 DSH 版本分别打开同一测试仓库，验证发现、授权弹窗、拒绝、模型实际读取与更新、下一轮增量和并行延迟。停用、升级、卸载前后核对知识目录、根标记、回收内容保留。未具备环境时列出缺失的宿主版本和未验证项，不用替身代替实机结论。
4. 记录命令、版本、目录隔离办法、实际计数、故障及未测范围。复查规格第 6 节与 Review Focus，检查 `git diff --check`、`git diff --cached --check` 及完整待提交内容，确认没有私人数据、密钥和构建产物。

**Step 5 — 提交**　实测当天按以下命名保存并暂存验证记录。若跨日，使用实际记录日期。

```powershell
git add -- AGENTS.md README.md README.en.md CONTRIBUTING.md SECURITY.md CHANGELOG.md docs/acceptance.md
git add -- docs/specs/2026-12-24-cuenib-design.md docs/specs/2026-12-24-cuenib-desktop-design.md docs/specs/2026-12-25-cuenib-dsh-design.md
git add -- plugin/rules/AGENTS.md plugin/dsh/rules.md plugin/dsh/locale/zh-CN.json plugin/dsh/locale/en-US.json tests/storage.rs tests/dsh.rs
$record = "docs/validation/$(Get-Date -Format yyyy-MM-dd)-shared-memory-windows.md"
git add -- $record
git commit -m "docs(memory): document shared storage and verify manual upgrades"
```
