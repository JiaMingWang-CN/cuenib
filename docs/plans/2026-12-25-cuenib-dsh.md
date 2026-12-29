# Cuenib 接入 DeepSeek Harness 实施计划

- **状态**：已批准并随 v0.2.0 实现（2026-12-25，验证见 [DSH 验证记录](../validation/2026-12-25-dsh-windows.md)）；独立 `~/.dsh/cuenib/` 等路径约定已由[跨宿主共享记忆库设计规格](../specs/2026-12-26-cuenib-shared-memory-design.md)取代。

> **致执行代理 / 工程师**　批准后本计划只读，用宿主任务列表或会话记录进度。按依赖和 Execution Mode 推进。每项均受 Global Constraints 和 Interfaces 约束。实测偏离 Expected 时先排障。交付前在当前版本复验，分列成功、失败和未验证原因。

**Goal**　在 Windows 本机 DSH 标准模式中纠正项目 A 的包管理器，在创造模式与 CLI 新会话中按需读回并使用。另一工作树、项目 B 和 AGY 不能通过插件读到它。

**Architecture**　一个原生 Cordis Host bundle 接入工具管线和会话事件。每次私有协议交换启动一个短命的 cuenib.exe dsh 子进程，复用 v2 Rust 内核。按真实管道、真实 NTFS 文件和隔离宿主三个层次验证。

**Tech Stack**　Windows x64 MSVC，Rust Stable，edition 2024，Cargo 最低 1.89，本机 1.100.1。沿用 Cargo.lock 的 rmcp 3.17.0、serde-saphyr 3.1.0、windows-sys 0.101.0。DSH 0.4.0-alpha.1 自带运行时，ESM，开发验收采用 Node 26.13.0 内置测试器与 PowerShell 7。

**Spec**　[已批准的 DSH 规格](../specs/2026-12-25-cuenib-dsh-design.md)。实施与终审逐条对照第 5、6 节。

## Execution Mode

实施已完成；本节保留原规划约定。

## Global Constraints

- 仅扩展 Agent 插件。无桌面管理器、远程执行、跨库共享、迁移、预设改写、数据库或后台服务。保留 MITNC-1.0 源码可见表述和第三方署名。
- 固定当前用户的 `~/.dsh/cuenib/`，忽略 DSH_HOME 对记忆位置的影响。AGY 保持 `~/.gemini/cuenib/`。两库根标记、会话、凭据、锁、缓存、临时文件和回收站独立。无回退。仅在子进程级重定向测试用户目录，真实宿主使用独立 Windows 测试账户，不触碰个人配置和数据。
- 规划时 HEAD 为 f87ec2a，v2 和 tests/storage.rs 尚未提交。先核对 git status、完整差异和根版本。以包含路径分组、改名、回收和冲突保护的 v2 工作树为基线。若并行更新，重新核对接口。保留原修改，不还原或捎带提交。v2 尚未单独入库时可在隔离副本验证，延后依赖该基线的提交，不从 v1 单独切出失去 v2 的分支。
- 按本机包 dsh-doc 指引核对同版工具、事件和 bundle 声明。先核对清单与锁文件，新增 API 先查 Context7，再对照同版源码。禁止用主分支接口猜测预发布版。下列新接口均为实施目标，非当前已支持能力。
- 每个用例单独走 Step 1–4。先写测试，运行 Step 4 命令，确认因本轮目标缺失而红，再最小实现、复跑至绿。既有行为已通过就记录基线。测试中用字面量、预置文件和独立进程推导预期。只替代宿主事件、选定工作区和审批结果，不模拟 Rust、锁或磁盘。Node 用例均从仓库根启动，先 `cargo build --locked`，夹具把 debug 二进制和 bundle 复制到含中文及空格的临时目录。
- 每项 Step 5 前复查完整差异、敏感信息和下列全检，Task 3 起先执行 `cargo build --locked` 再加 `node --test tests/dsh/*.test.mjs`，Task 6 起在 Node 套件前加 `pwsh -File scripts/check-dsh-package.ps1`。仅在实施已获提交授权且基线可独立提交时执行所列命令。已有改动用分块暂存，只提交本项，核对 git diff --cached。不得提交产物、个人数据，不推送、不打标签、不发布。

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
pwsh -File scripts/check-package.ps1
```

## Review Focus

1. 同名会话或根目录联接可能把初始化、缓存和回收写到 AGY。预置哨兵验证拒绝前后原件和目录树不变（Task 2、4）。
2. 审批期间 A 切到 B、切回 A 或嵌套调用继承父权限。逐执行令牌捕获会话及工作区变更序号，失配不发起操作（Task 3）。
3. 两进程竞争一个凭据或落盘后断管。仅一个消费成功，不确定结果只重查不重放（Task 2、4）。
4. 压缩、拒绝、旧消息迟到或并发读取导致目录漏发、已读状态丢失。仅当前待发消息可确认，确认不能覆盖新读标记（Task 5）。
5. 包内缺文件、升级卸载删库或 CLI 未加载同一 profile。验解压内容、真实新会话可见性和停用后原件，分入口报告（Task 6、7）。

## 文件职责与公共协议

- Task 1 集中五工具契约与已授权执行。Task 2 定位根并实现单次凭据。Task 3 接通宿主读链。Task 4 开放受控写链。Task 5 投递自动目录。Task 6 独立打包和 CI。Task 7 实机验收和中英文说明。新宿主资源放在 plugin/dsh/，原 AGY 包必须排除该子树，首次新增资源时就检查。
- Rust 签名中 Result 为 crate::contracts::Result，Value 为 serde_json::Value。新内部函数用 pub(crate)，仅二进制入口公开。JS 签名以 JSDoc 表示，HostContext、Exec 取自同版 Cordis Context 与 ToolExecution。业务 schema 唯一来源为 Rust 五工具定义，DSH 类型转换不得放宽字段。
- 私有协议 v1 每进程一条 UTF-8 JSON 请求，stdin EOF 结束，stdout 仅一条 `{ok:true,value}` 或 `{ok:false,error:{code,message}}`。业务错误正常退出，断管、非零退出或非法响应单独处理。命令行只传 dsh，不传路径、正文或凭据。固定从包内 bin 启动，禁用 shell，关闭句柄，禁止把宿主密钥透传给子进程。
- `ScopeSnapshot = {session:string, cwd:string|null, epoch:string}`，epoch 表示会话中最近一次已提交工作区变更的位置，初始为 header。每次从可信会话重新构造。`Call = {scope:ScopeSnapshot, call:string, tool:string, args:object}`。call 是每个 exec.token 独立生成的随机标识，不用模型 callId。凭据不得写进工具参数、日志或会话。每个请求带 `v:1` 和 op。工具操作使用 issue、invoke 两次独立交换，第一步仅签发，第二步原子消费并执行一次。禁止通过对外工具暴露这些控制操作。

测试夹具统一约定

- Task 3 起 `Fixture` 提供 `root: string`、`call(name: string, args: object, exec: Exec): Promise<unknown>`、`close(): Promise<void>`。用真实 apply 注册的定义与监听器驱动事件，业务失败以带 code 的错误返回测试端。只在替身边界提供宿主服务，不要求本机全局安装 DSH 包。测试结束关闭本次子进程、释放监听并仅清理本次临时目录。
- Task 4、5 的 Node 复验前均重新运行 `cargo build --locked`，避免 cargo test 复用不同位置的旧二进制。Task 6 起先完成 Release 与两包构建再验证归档。若夹具新增事件驱动方法，纳入该任务的 tests/dsh/fixture.mjs 差异检查与精确暂存。

### Task 1: 保留 AGY 授权入口，分离五工具执行

**Depends On:** None

**Files:**
- Create: src/operations.rs
- Modify: src/lib.rs (模块导出) src/mcp.rs (CuenibServer::tool_definitions、dispatch、json_ok、json_err)
- Test: tests/host.rs tests/roundtrip.rs

**Interfaces:**
- Consumes: `crate::host::bind(input: &Value) -> Result<Context>`，`crate::catalog::scan_with_diagnostics(ctx: &Context, trash: bool) -> Result<ScanResult>` 与现有 read、write、forget、restore。
- Produces: `crate::operations::execute(ctx: &Context, name: &str, args: &Value) -> Result<Value>` 和 `crate::operations::schemas() -> Value`，后者返回按五个原工具名索引的输入 JSON Schema。

**Step 1 — 行为测试**
- `agy_still_requires_binding` 实际 MCP 未绑定调用 `assert_eq!(err["code"], "UNTRUSTED")`，以真实 Hook 签发后首次成功，重放失败。
- `five_tools_keep_wire_contract` 核对 tools/list 的五个名称、写入必填项 scope/id/note、空列表 `assert_eq!(page["items"], json!([]))`，复跑改名、手改和回收链。

**Step 2 — 验证基线**　先跑 Step 4 及全检。记录 v2 基线已有失败，定位后只处理本计划引入的差异，缺少 v2 契约时先解决依赖。

**Step 3 — 实现**　从 dispatch 中提取绑定后的参数校验与业务调用。保持 AGY 初始化、元数据、内部字段处理、原错误 JSON 与 MCP 响应封装位置。schemas 和 MCP 共用同一份定义，禁止通过 MCP 暴露免绑定的 execute。

**Step 4 — 验证**　`cargo test --locked --test host --test roundtrip --test storage --test write --test trash`

**Expected**　重构前后业务结果一致，伪造和重放仍失败。

**Step 5 — 提交增量**
```powershell
git add -- src/operations.rs src/lib.rs src/mcp.rs tests/host.rs tests/roundtrip.rs
git diff --cached --check
git commit -m "refactor(core): share validated memory operations"
```

### Task 2: 独立根与一次性调用，跑通真实目录读取

**Depends On:** Task 1

**Files:**
- Create: src/dsh.rs src/dsh_ticket.rs
- Modify: src/main.rs (main) src/lib.rs (模块导出) src/host.rs (cuenib_root、ensure_root_initialized、BindingRecord)
- Test: tests/dsh.rs

**Interfaces:**
- Consumes: Task 1 两个 operations 接口，`crate::scope::resolve_project(roots: &[PathBuf], active_root: Option<&Path>) -> Result<Option<String>>`，`crate::host::random_hex(num_bytes: usize) -> Result<String>`。
- Produces: `cuenib::dsh::run() -> Result<()>`。`cuenib.exe dsh` 支持 `schemas → value`、`issue {request:Call} → {ticket:string}`、`invoke {request:Call,ticket:string} → 业务值`，本项仅接受 memory_list、memory_read。

**Step 1 — 行为测试**
- `isolated_list` 在两个根写入不同哨兵，DSH_HOME 指第三处，`assert_eq!(ids, ["仅DSH"])`，验证其他两处字节及目录未变。未知非空根、v1、损坏标记、祖先联接指向 AGY 时 `assert_eq!(err["code"], "ROOT_CONFLICT")`。硬链接文件不返回正文。
- `ticket_one_winner` 两个子进程消费同一票据，`assert_eq!((success, untrusted), (1, 1))`。独立替换会话、调用、工具、参数、根、epoch，过期、AGY 凭据和重放均为 UNTRUSTED。非法协议、额外请求拒绝，参数含授权字段不执行。
- `project_scope` 无明确根只列全局，项目读取 SCOPE_DENIED。等价路径同组，子目录、另一工作树和移动后的路径不见原项目，长路径元数据篡改被拒绝。

**Step 2 — 验证基线**　新增子命令前应返回用法错误。入口可用后逐个确认校验缺失会泄漏哨兵或错误接受请求。

**Step 3 — 实现**　仅在 dsh 入口执行任何文件操作前一次性锁定进程宿主，默认 AGY，禁止环境变量和请求选根。所有内部初始化及递归重试都走同一根函数。使用独立的短期票据目录，记录规范化参数摘要、完整范围与调用标识，沿用 120 秒有效期。用不可覆盖创建及原子独占认领，先消费再比较，失配不复活。只保留摘要和关联信息。调用 schema 查询不初始化库。对 DSH 会话状态读改写建立跨进程互斥，顺序为会话锁再域锁。

**Step 4 — 验证**　`cargo test --locked --test dsh --test read --test host --test storage`

**Expected**　正例真实读到预置记录，非法调用无业务副作用，AGY 回归通过。

**Step 5 — 提交增量**
```powershell
git add -- src/dsh.rs src/dsh_ticket.rs src/main.rs src/lib.rs src/host.rs tests/dsh.rs
git diff --cached --check
git commit -m "feat(dsh): isolate storage and consume single-use read tickets"
```

### Task 3: 从 DSH 执行管线安全调用列表和读取

**Depends On:** Task 2

**Files:**
- Create: plugin/dsh/index.mjs plugin/dsh/bridge.mjs plugin/dsh/scope.mjs tests/dsh/fixture.mjs
- Modify: scripts/check-package.ps1 (pluginSrc复制及归档清单)
- Test: tests/dsh/tools.test.mjs

**Interfaces:**
- Consumes: Task 2 私有协议，DSH `ctx.tools.register`、`tools/pre-execute`、`exec.token`、`exec.agent.session`、`ctx.workingDirectory.get/host` 与已提交工作区事件。
- Produces: `index.mjs` 导出 `inject` 与 `apply(ctx: HostContext): Promise<void>`，`scope.mjs` 导出 `snapshot(ctx: HostContext, agent: Agent): ScopeSnapshot`，`bridge.mjs` 导出 `exchange(request: object, signal: AbortSignal): Promise<unknown>`。测试入口 `fixture.mjs` 的 `openHost(): Promise<Fixture>` 提供临时用户、真实子进程与事件驱动。

**Step 1 — 行为测试**
- `local read keeps body private until requested` 从注册工具调用，`assert.equal(list.items[0].body, undefined)`，读取后 `assert.equal(record.body.trim(), "只用 pnpm")`。根为 null 且工作目录有哨兵时不可命中。
- `denial never reaches disk` 用拒绝、取消、审批不可用、缺 Agent、远程、重复 token、A→B→A 和嵌套独立调用覆盖。`assert.equal(existsSync(root), false)` 在全新库的拒绝路径成立。两个不同 token 即使 callId 相同也不得串用。检查 AGY 解压目录无 dsh 子树。

**Step 2 — 验证基线**　先以真实适配层加载失败定位缺失入口，再核实负例确实触发策略分支。

**Step 3 — 实现**　注册本地工具，按同版工具定义格式从 schemas 转换输入，严格拒绝额外路径、内部凭据及审批字段。pre-execute 在 next 前捕获范围，返回原决策。仅实际 execute 消费对应 token，签发前和 invoke 前重核会话、epoch、活动根及取消信号。无快照拒绝。清理结束、取消与卸载时的监听和进程。AGY 包改为显式复制 plugin.json、hooks.json、mcp_config.json、assets 和 rules，使用干净暂存目录。

**Step 4 — 验证**　`cargo build --locked` 后 `node --test tests/dsh/tools.test.mjs`，再跑 Release 与原验包脚本。

**Expected**　真实 Rust 返回两种读取结果，拒绝不签发凭据，错误信息无敏感内容，AGY 包保持原文件集合。

**Step 5 — 提交增量**
```powershell
git add -- plugin/dsh/index.mjs plugin/dsh/bridge.mjs plugin/dsh/scope.mjs tests/dsh/fixture.mjs scripts/check-package.ps1 tests/dsh/tools.test.mjs
git diff --cached --check
git commit -m "feat(dsh): bind native read tools to local executions"
```

### Task 4: 完成写入、改名、遗忘及恢复

**Depends On:** Task 3

**Files:**
- Modify: src/dsh.rs (工具允许范围) plugin/dsh/index.mjs (apply) plugin/dsh/bridge.mjs (exchange)
- Test: tests/dsh/write.test.mjs tests/dsh.rs

**Interfaces:**
- Consumes: Task 1 execute，Task 2 issue/invoke，Task 3 apply、exchange、openHost。`crate::store::write(ctx: &Context, input: Write) -> Result<WriteResult>`，同模块 forget、restore 经 execute 调用。
- Produces: 在相同协议开放 memory_write、memory_forget、memory_restore。沿用 camelCase 的 expectAbsent、base、note、reason、trash、permanent 参数，trash=true 时 id 为具体 trashId。写操作发出后响应丢失由适配层报告 `OUTCOME_UNKNOWN`，指示重新列出并读取。

**Step 1 — 行为测试**
- `read_before_rename` 新建 id 与名称不符 INVALID_INPUT，同名不同内容不覆盖。`assert.equal(created.status,"created")`。同 ID 的 AGY、另一会话或子会话不能借用已读证明。先读再改名 `assert.equal(updated.id,"包管理器")`，旧 ID 失效。手改后旧基线不得覆盖，非法敏感内容 SENSITIVE_CONTENT。
- `two_trash_batches` 同名先后软移除两次，`assert.notEqual(a.trashId,b.trashId)`，读后恢复指定批次，目标占用 EXISTS 且另一批仍在。拒绝通配永久删除。原件与回收项分别验证明确永久删除只影响指定对象。合并时先核实目标，来源版本冲突保留双方并报告部分完成。
- `lost_reply_is_not_a_retry` 在真实子进程写入完成后由测试端丢弃响应，核对 `assert.equal(error.code,"OUTCOME_UNKNOWN")` 与一次实际版本变化。审批拒绝、执行前超时均无写入。两进程基于相同版本并发更新，仅一方成功，另一方不得覆盖。

**Step 2 — 验证基线**　写工具尚未注册或票据层拒绝。先验证完整成功路径，再逐个破坏前置条件。

**Step 3 — 实现**　扩充双端允许集合，复用 store 现有校验、域锁、版本和写后核验。保留宿主原始策略，不追加弹窗，不绕过拒绝。将确定的业务错误与执行后未知结果分开。故障注入只在测试管道端实施。

**Step 4 — 验证**　`cargo test --locked --test dsh --test write --test trash --test storage` 和 `node --test tests/dsh/write.test.mjs`

**Expected**　五工具全部穿过同一授权路径，手改和并发原件可核验，未知结果没有第二次调用。

**Step 5 — 提交增量**
```powershell
git add -- src/dsh.rs plugin/dsh/index.mjs plugin/dsh/bridge.mjs tests/dsh/write.test.mjs tests/dsh.rs
git diff --cached --check
git commit -m "feat(dsh): expose versioned writes and trash operations"
```

### Task 5: 按会话提交目录并接入 Agent 规则

**Depends On:** Task 4

**Files:**
- Create: plugin/dsh/delivery.mjs plugin/dsh/rules.md
- Modify: plugin/dsh/index.mjs (apply) src/dsh.rs (协议分发) src/session.rs (plan_delivery、confirm_delivery) src/host.rs (SessionState)
- Test: tests/dsh/delivery.test.mjs tests/index.rs tests/dsh.rs

**Interfaces:**
- Consumes: Task 3 snapshot、exchange、openHost，Task 4 五工具。`crate::session::plan_delivery(ctx: &Context, entries: &[Entry], invocation_num: Option<u64>) -> Result<DeliveryOutcome>`，`crate::index::page(entries: &[Entry], cursor: Option<&str>) -> Result<Page>`。
- Produces: `delivery.mjs` 的 `registerDelivery(ctx: HostContext): void`。新增 `plan {scope,messageId,force:boolean} → {message:string|null,deliveryId:string|null}` 与 `confirm {scope,messageId,deliveryId} → {accepted:boolean}`，均走 v1 管道。AGY confirm_delivery 原签名保留。

**Step 1 — 行为测试**
- `only_committed_message_counts` 首轮名称、摘要和 ID 可见，无正文，保留先前消息及字面量 {{cwd}}。拒绝、空首步、取消不确认。确认后无变化 `assert.equal(next.message,null)`，旧确认、其他会话及错误 ID `assert.equal(reply.accepted,false)`。并发已读状态保留。压缩丢失消息与恢复不确定时重发。
- `bounded_context` 独立计算实际转义后的 UTF-8 字节，`assert!(bytes <= 16384)`。构造 16383、16384、16385 字节候选，前两者容纳，超限分页。13107 与 13108 字节分别验证未达和达到 80%，按最终渲染字节计，固定其他字段。名称优先、剩余量、中文转义和变更后 STALE_CURSOR 均核验。
- `changes_survive_resume` 新建、改名、手改、遗忘、恢复及切区后核对当前目录。手改正文后 summaryStale 和 needsRead 为真，重读只消除本会话 needsRead。坏文件有诊断且不暴露内容，非本地或无工具 Agent 不投递。

**Step 2 — 验证基线**　初始没有自动目录。逐一验证提前确认、旧确认覆盖与错误截断可被测试捕获。另保留仅有一条超长摘要的样例，断言仍可按 ID 读取，不能截断成另一结论。

**Step 3 — 实现**　参考同版 agent-instructions 的 agent/pre-step 和 session/event。只给可调用工具的本机会话追加背景消息，保留 next 的其他贡献，禁止模板插值。每轮首步或范围失效时检查。持久化待发标识和指纹，已提交 user/message 的会话、域、消息 ID 与当前待发批次同时匹配才确认。确认锁内合并最新状态。无可见性证明时重列，不自定义事件。按 plugin/rules/AGENTS.md 同步主动记忆、补查去重、冲突先问、禁存敏感信息、永久删除与真实报告规则，去除 AGY 专属路径与字段。

**Step 4 — 验证**　`cargo test --locked --test dsh --test index` 和 `node --test tests/dsh/delivery.test.mjs`

**Expected**　无漏发和跨域确认，未变化不重发，超限可翻页，目录故障不阻断普通对话。

**Step 5 — 提交增量**
```powershell
git add -- plugin/dsh/delivery.mjs plugin/dsh/rules.md plugin/dsh/index.mjs src/dsh.rs src/session.rs src/host.rs tests/dsh/delivery.test.mjs tests/index.rs tests/dsh.rs
git diff --cached --check
git commit -m "feat(dsh): confirm bounded catalogs on committed session messages"
```

### Task 6: 生成独立可安装的 DSH 包并接入 Windows CI

**Depends On:** Task 5

**Files:**
- Create: plugin/dsh/package.json plugin/dsh/cordis.patch.yml plugin/dsh/locale/zh-CN.json plugin/dsh/locale/en-US.json scripts/check-dsh-package.ps1
- Modify: .github/workflows/windows.yml (windows-checks)
- Test: tests/dsh/package.test.mjs

**Interfaces:**
- Consumes: Task 3–5 的 plugin/dsh 模块与 rules.md，target/release/cuenib.exe、plugin/assets/logo.svg、LICENSE、原 AGY 验包脚本。
- Produces: `pwsh -File scripts/check-dsh-package.ps1` 输出 dist/cuenib-dsh-windows-x64.zip 及同名 .sha256。`-VerifyOnly -Archive <绝对路径>` 只校验给定归档。成功退出 0，缺件或烟测失败非零。

**Step 1 — 行为测试**
- `reject_missing_payload` 复制有效包到临时目录，分别删掉可执行文件、规则、补丁、模块或许可，重算校验值后 `assert.notEqual(result.status,0)`，确认因缺件失败。
- `clean_install_tree` 独立核对 SHA-256，在中文空格路径解压，`assert.equal(pkg.engines.dsh,"0.4.0-alpha.1")`，从解压目录加载模块，走五工具写读和目录确认。AGY 包无 DSH 资源，DSH 包无 AGY hooks.json 和 mcp_config.json。

**Step 2 — 验证基线**　第一轮缺少产物，生成后再验证缺件负例，每个负例须先有通过的对照包。

**Step 3 — 实现**　按同版 dsh-doc 的 host-plugin、plugin-development 与版本规则，bundle 包名 @local/cuenib，行 ID cuenib，type=module，导出 ./index.mjs、locale 和图标，dsh.bundle.patch 指向 ./cordis.patch.yml。显式收集模块、规则、双语元数据、原标志、许可和 bin 下的二进制。以唯一临时路径构建、校验后输出，拒绝归档路径越界。CI 固定测试 Node 版本，在原 Release 后运行 Node 套件及两包验收，实机另列。package.test.mjs 正例自行生成临时测试包或调用默认验包后验证，验包脚本不得反向调用该测试。

**Step 4 — 验证**　`cargo build --release --locked`、`pwsh -File scripts/check-package.ps1`、`pwsh -File scripts/check-dsh-package.ps1`、`node --test tests/dsh/package.test.mjs`。

**Expected**　两个包通过各自验收，篡改和缺件返回非零，CI 无个人配置依赖。

**Step 5 — 提交增量**
```powershell
git add -- plugin/dsh/package.json plugin/dsh/cordis.patch.yml plugin/dsh/locale/zh-CN.json plugin/dsh/locale/en-US.json scripts/check-dsh-package.ps1 .github/workflows/windows.yml tests/dsh/package.test.mjs
git diff --cached --check
git commit -m "build(dsh): verify separate Windows host bundles"
```

### Task 7: 实机双向验收并限定支持声明

**Depends On:** Task 6

**Files:**
- Create: docs/validation/2026-12-25-dsh-windows.md
- Modify: README.md (入口和安装) README.en.md (对应英文段落) CHANGELOG.md (Unreleased) docs/acceptance.md (验收索引)
- Test: docs/validation/2026-12-25-dsh-windows.md

**Interfaces:**
- Consumes: Task 6 通过校验的两个归档及对应 SHA-256，Windows x64 隔离测试账户，DSH 0.4.0-alpha.1、AGY Desktop 与 CLI。
- Produces: 上述验证记录写明实际日期、版本、配置、包摘要、复验步骤、观测结果和证据范围。无新增程序接口。

**Step 1 — 行为测试**
- `new_session_applies_correction` 安装前记录插件清单和测试库摘要。通过 DSH 插件管理器添加已解压的本地包，确认行启用。标准模式 A 纠正 npm 为 pnpm，创造模式新会话检查目录仅有名称和摘要，再要求读取细节并提出安装命令。独立记录 `目录含约定`、`正文读取成功`、`建议为 pnpm`。CLI 在同一 profile 改写，Desktop 新会话读回，再反向验证。不能仅凭答对命令判通过。
- `host_policy_and_isolation` 每个入口检查五工具可见性、手改冲突、软遗忘、指定批次恢复与明确永久删除。让宿主分别允许和拒绝，核对磁盘。检查不同工作树、无根、压缩、换区、重启、停用及卸载。AGY 新会话无法看到 DSH 哨兵，AGY 双端仍互通。重装后原件可读。

**Step 2 — 验证基线**　安装前确认没有同名插件干扰，无法获得隔离环境、审批通道或真实 CLI 会话时单列未验证，不在个人环境补跑。

**Step 3 — 实现**　只安装通过校验的 bundle，不直接改 profile。记录实际审批差异和冷启动、无变化步骤用时及额外上下文字节。比较停用前后 Markdown 与回收项摘要。两版 README 同步已验证版本、安装、独立路径、v2 隔离、权限边界、卸载保留和优先由 Agent 同步维护名称、摘要、正文的建议。变更记录仅写实测范围。

**Step 4 — 验证**　复跑 Global Constraints 全检与上述两组跨入口操作，`git diff --check` 并逐项对照规格第 6 节。

**Expected**　逐入口保留通过、失败、未测证据。任一关键项失败时回到责任 Task 修复复验。未验证的能力不标记通过，独立终审同时检查规格和 Review Focus。

**Step 5 — 提交增量**
```powershell
git add -- docs/validation/2026-12-25-dsh-windows.md README.md README.en.md CHANGELOG.md docs/acceptance.md
git diff --cached --check
git commit -m "docs(dsh): record verified host compatibility and limits"
```
