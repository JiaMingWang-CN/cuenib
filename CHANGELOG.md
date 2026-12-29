# Cuenib 变更记录

## v0.4.0 (2026-12-29)

- **可选后台记忆提取器与轻量化队列重构（`cuenib extract` / `cuenib extractor check [--ping]`）**：
  - 引入 `ureq 3`（`rustls-no-provider` + `rustls-webpki-roots` + `ring` + `json`，无 OpenSSL DLL）与 `url 2`，支持 `deepseek`、`openai-chat`、`openai-responses` 三种协议；`enabled` 默认为 `false`，仅显式启用才外发与暂存本地队列。
  - 新增统一 `CollectedTurn` v2 轮次模型与按宿主/会话隔离的本地文件队列（`~/.cuenib/runtime/<host>/extractor/queue/`），先持久化队列再推进采集游标，按 `turn_id` 幂等去重；单会话串行消费者按需启动，满足 `intervalTurns`（默认 5，范围 1–64）、清洗后 6000 字、实质改动/失败修复验证、可靠结束/项目切换或空闲 5 分钟刷出尾批后自动退出并清理原始队列。
  - 新增大块噪音折叠清洗（文件读取、大段成功日志、失败报错栈保留、代码修改摘要、超长单轮按事件分段保同 `turn_id`）及两步异步整理：Step 1 维护 5 字段滚动会话总结（仅后台衔接，不向主 Agent 注入，支持 checkpoint 复用）；Step 2 检索当前项目与全局库相关旧条目，返回 `create`、`update`、可恢复软作废 `forget` 或 `skip`，区分用户决定、Agent 建议与验证证据；兼容 BOM 与单层 JSON 围栏，非法记忆名及可纠正输出每批最多补试一次，跨会话冲突重读重试，后台写入跳过同域同正文新建与无变更更新并对纯单层短横线列表去重。
  - 新增 `extractor.allowForget`（默认 `true`），后台仅允许可恢复软作废到 `.trash`（始终禁止永久删除）；设为 `false` 时跳过并记录 `forget_unauthorized`。显式 `memory_write` 仅向本轮附加 `explicitWrites` 引用而不丢弃同轮排错经验；显式 `memory_forget` 轮转遗忘代号并立即清理旧队列与滚动总结；两端遇到空白、截断或格式错误的遗忘代号时暂停消费并保留待处理队列。
  - AGY 新增扁平 `Stop` Hook（Windows 下禁用父句柄继承，确保 stdout 立即 EOF）并将 `PostToolUse` 改为 `matcher: ".*"` 补齐工具结果（未启用提取器时零锁直接返回 `{}`），轮末日志未写完时后台默认最多等待 30 秒并在超时后保留队列补读；DSH 接入轻量持久化游标采集器（支持 `inheritedEventCount` 分支排除、`compaction/*` 暂停、`turn/end` 落盘确认）、`buildExtractorEnv` 环境隔离及四类读工具读取 `~/.cuenib/config.json` 拦截。
  - 精简本地隐私拦截：仅当用户明确拒绝记忆或明确禁止外发、发送给外部模型或第三方时整轮排除，只读/一次性/临时任务限制不再拦截；强化脱敏（含残缺 PEM 私钥正文）；常规 `extractor.log`（256 KiB 轮转）不保存对话正文；新增默认关闭的 `extractor.logConversations`（按宿主在 `conversations.jsonl` 最多保留 1 MiB 脱敏总结与证据）。
- **移除主动写入提醒并统一显式维护规则**：
  - 移除五类主动写入提醒与空目录保存提示，删除双端旧步数统计、纠正词匹配与清单进度触发（`update_steps`/`todo_write`）；统一双端规则与 `COMPACT_CORE_RULES`（允许自主调用 `memory_list`/`memory_read`，仅用户明确要求时调用 `memory_write`/`memory_forget`/`memory_restore`）。未配置或禁用提取器时无自动保存兜底。
- **回收站与目录可靠性修复**：
  - 普通遗忘先校验回收站元数据，损坏或不可读时保留活动条目；恢复和永久清除同步移除该条元数据，提交后同步失败返回 `META_NOT_SYNCED`；活动条目创建和恢复遇目录枚举异常时明确返回 I/O 错误。
- **验包与基准脚本更新**：
  - `scripts/check-package.ps1` 增加 `Stop`、空根 `extractor check` 与必须通过 Python PE 解析检查无 OpenSSL DLL 的验证；`scripts/check-dsh-package.ps1` 纳入 `extractor.mjs` 并烟测配置读拦截与环境隔离；`scripts/measure-hook.ps1` 增加 `Stop` 基准。
- **验证状态**：
  - 本次重构已通过隔离自动化测试、双宿主验包与 Hook 基准；重构后的两端实机交互会话及真实外部模型运行仍待实测（历史阶段验证见[首版提取器验证](docs/validation/2026-12-27-decoupled-extractor-windows.md)与[双轨触发验证](docs/validation/2026-12-28-dual-track-extractor-windows.md)）。

## v0.3.3 (2026-12-27)

- **适配 DSH `0.4.0-alpha.3` / `0.4.0-rc.1`**：
  - 将 `plugin/dsh/package.json` 的 `engines.dsh` 扩展为 `0.4.0-alpha.1 || 0.4.0-alpha.2 || 0.4.0-alpha.3 || 0.4.0-rc.1`（无需版本豁免），同步 `scripts/check-dsh-package.ps1`、`tests/dsh/package.test.mjs`、`AGENTS.md` 与双语 `README`，并补充 [DSH 0.4.0-rc.1 隔离回放验证](docs/validation/2026-12-27-dsh-rc1.md)。
- **修复并发首次初始化与目录扫描错误处理**：
  - `src/host.rs::ensure_root_initialized` 抽出 `inspect_root_state` 复用标记二次核对，消除检查 `cuenib.root.json` 与枚举根目录之间的竞争窗口，防止并发首次初始化误报 `ROOT_CONFLICT`，并补充 10 进程并发回归测试（`tests/host.rs`）。
  - `src/catalog.rs` 移除 `exists()`、`read_dir.flatten()`、`is_reparse_point()` 和 `is_file()` 对非 `NotFound` I/O 错误的静默吞没，统一显式返回 `IO_ERROR`（`merge_meta_cache` 全量重建遇枚举/属性错误时放弃覆写），防止不完整扫描推进投递状态或误报删除；补充单测与 `tests/read.rs` ACL 集成回归测试。
- **跨宿主共享 v2 知识库与宿主运行态隔离**：
  - AGY Desktop/CLI 与 DSH 统一读写 `~/.cuenib/`（固定取自 `USERPROFILE`，回退 `HOME`，忽略 `DSH_HOME`），`cuenib.root.json` 保持 v2 并宽容未知扩展字段；运行态与一次性凭据隔离在 `~/.cuenib/runtime/agy/` 与 `~/.cuenib/runtime/dsh/`。不探测、迁移、回退或清理旧 `~/.gemini/cuenib/` 与 `~/.dsh/cuenib/`。
  - 双端 `PreToolUse` / `tools/pre-execute` 直写硬拦截统一切换至 `~/.cuenib/`（含知识层与两端 `runtime/`），修复未存在相对路径（如 `../.cuenib/...`）的词法归一化，放行相邻同前缀目录、已弃用旧目录、只读和 Shell 工具。
  - 强化重解析点与硬链接防护：允许用户主目录本身为合法 NTFS 联接，拒绝根标记、内部目录、锁、凭据、会话、缓存与 `.tx-*` 事务文件的链接/硬链接。
- **有界锁超时、分阶段投递降级与缓存一致性**：
  - 引入单调时钟请求级 8 秒锁预算与单锁 3 秒上限（`LOCKFILE_FAIL_IMMEDIATELY` + 有上限退避重试），修复无超时阻塞风险。
  - AGY `PendingDelivery` 增加 `delivery_id` 批次匹配，输出前 `IO_ERROR` 在 AGY 与 DSH 均注入纯文本降级提示且不覆盖已确认基线（DSH 错误提示标记 `form: 'notice'` 避免误判目录可见）；输出后确认失败保留待发状态以便下轮重投。
  - `ScopeLock` 支持共享读锁与非阻塞排他缓存锁；目录扫描采用两阶段锁内读取 + 锁外按条目合并 `.meta.json`（稳态零写缓存、只改正文不覆写基线），并在显式结果返回 `UNLOCKED_READ` / `META_UNAVAILABLE` / `META_NOT_SYNCED` 诊断或告警而不回滚已提交正文。
- **文档与规则同步**：双端规则新增共享库宿主标签提示；同步 `AGENTS.md`、`CONTRIBUTING.md`、`SECURITY.md`、双语 `README`（含手工升级与双库合并步骤）、DSH locale 及历史文档归档/取代导航。

## v0.3.2 (2026-12-26)

- 修复 DSH `0.4.0-alpha.2` 拒绝安装或启动时跳过 Cuenib 的问题。插件明确支持 `0.4.0-alpha.1` 和 `0.4.0-alpha.2`，无需版本豁免。
- 同步验包脚本和回归测试，补充 [alpha.2 隔离实测](docs/validation/2026-12-26-dsh-alpha2.md)。AGY 同步版本号。记忆格式、工具、权限和提醒策略保持不变。

## v0.3.1 (2026-12-26)

- 记录 [AGY 与 DSH 各四轮真实模型验收](docs/validation/2026-12-26-task-memory-windows.md)。AGY 验证了纠正后跨会话采用新约定。DSH 首轮漏存一项约定，补充后成功采用三项要求。一次无效游标调用经模型重试成功。
- 修复 AGY 轮次开始时状态不可写导致禁存提醒失效的问题。后续调用提供本轮输入时恢复抑制标记。修复两端将“不存在”和“请记住，以后不要保存明文密码”误判为禁止记忆的问题。
- 明确 AGY 和 DSH 的 `memory_write` 参数说明。缺少写入条件时，`PRECONDITION_REQUIRED` 同时提示新建和更新的调用方式，原有写入保护不变。
- 增加长任务清单阶段与收尾提醒（AGY 通过精确匹配 `^update_steps$` 的只读 `PostToolUse` 观察，DSH 复用 `tools/result` 观察成功的 `todo_write`）。仅保存有界指纹与状态，支持高水位、重排/改名重建基线、撤销清候选、乱序与重复去重、子代理与切区隔离、负向抑制（禁止记忆/只读/仅本次）、维护后 5 次调用冷却（与旧长循环兜底静音分离）、单次请求至多一条及无额外 DSH 桥接进程。不注册结束续跑。
- 补充提醒可靠性与准则质量改进：
  - AGY `try_save_session_state` 在会话状态不可写时抑制全部可选提醒并清理临时文件，不影响目录确认和已完成的记忆写入。
  - 双端 `matches_suppression` / `matchesSuppression` 改为短句级“否定词先于记忆动作”判定，覆盖“不要把这次的结果写入记忆”“这次不需要记住”“Do not save this result to memory”，保留“记住以后不要用 npm，统一用 pnpm”等正例纠正。
  - DSH 移除普通提醒对目录 `inflight` 的依赖，防止丢失确认阻塞后续轮次或触发多余桥接；取消、拒绝及换区提前返回前立即丢弃失效候选，异步返回后重核轮次与作用域，防迟到目录确认覆盖新轮状态。
  - AGY `src/mcp.rs::dispatch` 获取 `SessionLock` 后再执行 `operations::execute` 与 `record_tool_activity_locked`（锁顺序仍为先 `SessionLock` 后 `ScopeLock`，不改动共享执行入口），收紧与并发 Hook 的完整快照读改写窗口。
  - 精简更新双端准则与收尾句：强调摘要标明适用范围、长期纠正先重读再局部更新并保留有效约定、冲突以仓库现行规则为准、临时要求/一次失败不改长期记忆。

## v0.3.0 (2026-12-25)

- 精简两端常驻规则为 4 条核心语义判断准则，并补齐长任务清单收尾检查提示。
- 增强 Rust 服务端 `EXISTS`、`NAME_CONFLICT`、`CONFLICT` 和 `PRECONDITION_REQUIRED` 的报错自纠 Hint，附带当前版本或冲突 ID 及下一步调用指引（不泄露正文）。
- 升级 DSH 全模式投递：使用 `{ prepend: true }` 将目录与轻提醒包裹在 `<system-reminder>` 中并追加到消息末尾；`ptc` 模式明写 `await tools.memory_*` 调用示例；`minimal` 等 `complete: true` 预设清空系统规则时自动在首轮目录附带精简核心准则；支持信号词、8 轮间隔和长循环（`step >= 12`）单次收尾提醒，调用记忆工具后清零。`chat` 预设仍遵循宿主白名单。
- 升级 AGY 提醒策略：在 `invocationNum == 0` 且 `initialNumSteps` 递增满 8 轮时补充轻量提醒，在 `invocationNum >= 10` 长循环内最多触发 1 次收尾自检，成功调用记忆工具后清零。
- 在 AGY `PreToolUse` 和 DSH `tools/pre-execute` 增加文件写入/补丁类工具硬拦截，禁止直接改写记忆库目录（`~/.gemini/cuenib/`、`~/.dsh/cuenib/`），放行只读与 Shell 工具。
- 修正长循环收尾自检静音条件：仅写操作（`memory_write` / `memory_forget` / `memory_restore`）静音当轮长循环提醒，只读 `memory_list` / `memory_read` 仅重置间隔计数。
- 在 `memory_list` 返回结果附带 1 行即时 `hint`，说明新建 `expectAbsent` 与更新 `base` 写法（补齐 AGY Lazy MCP 查重后直接写入的参数指引）。
- 修复 DSH 仅通过 `run_code` 提供记忆工具时跳过目录投递的问题。按当前 Agent 的可见注册项核对工具，隐藏或被其他实现替代时不投递。
- 目录扫描出现异常时显示诊断数量，省略写入提醒。诊断数量变化后重新投递。

## v0.2.0 (2026-12-25)

- **升级注意**：两端使用 v2 存储格式。v0.1.0 的 v1 库会触发 `ROOT_CONFLICT`，原件保留，不自动迁移。升级前请完整备份。项目按规范化后的完整工作区路径隔离，子目录和不同 Git 工作树不再共享。记忆名称即 ID，改名后旧 ID 失效。
- AGY 和 DSH 的 `memory_list` 均明确用 `{}` 查询，按返回项的 `scope` 筛选，支持 `trash` 和 `cursor`。

- **DeepSeek Harness（DSH `0.4.0-alpha.1`）原生 Host bundle 接入（Windows x64）**：
  - 提取 `src/operations.rs` 共享五工具契约与已授权执行，保持 AGY `PreToolUse` → MCP 一次性绑定不变（`tests/host.rs`、`tests/roundtrip.rs`）。
  - 新增 `src/dsh.rs`、`src/dsh_ticket.rs` 与 `cuenib dsh` 私有协议 v1（`schemas`、`issue`、`invoke`、`plan`、`confirm`），一次性锁定 `~/.dsh/cuenib/`（忽略 `DSH_HOME`），防祖先联接与硬链接读取，并增加跨进程 `SessionLock`（先会话锁再域锁）。
  - 新增 `plugin/dsh/` 原生 Cordis Host bundle（`index.mjs`、`bridge.mjs`、`scope.mjs`、`delivery.mjs`、`rules.md`、`package.json`、`cordis.patch.yml`、双语 locale），按 `exec.token` 绑定本地范围快照、区分写后断管 `OUTCOME_UNKNOWN`、仅在 `user/message` 提交后确认目录且保留并发 `last_read`。
  - 新增 `scripts/check-dsh-package.ps1` 与 `tests/dsh/*.test.mjs`，更新 `scripts/check-package.ps1` 排除 `dsh` 子树，接入 `.github/workflows/windows.yml`（Node `26.13.0`）。
  - [DSH 验证记录](docs/validation/2026-12-25-dsh-windows.md)覆盖真实 Desktop 标准模式与模拟模型响应的真实 CLI。创造模式和跨入口双向会话尚未验证。CLI 的 `read-only` 预设仍允许写入记忆库。

## v0.1.0 (2026-12-24)

- **本地可构建插件实现（Task 1–6）**：
  - 初始化独立本地 Git 仓库、`Cargo.toml` / `Cargo.lock`、`.github/workflows/windows.yml` 与 `scripts/check-package.ps1`、`scripts/measure-hook.ps1`。
  - 实现 `cuenib.exe` 双入口（`cuenib hook` 与 `cuenib mcp`）及五个 MCP 工具：`memory_list`、`memory_read`、`memory_write`、`memory_forget`、`memory_restore`。
  - 实现 `PreToolUse` → MCP 一次性参数绑定与会话校验（不输出 `allow` / `force_ask`），支持直接与 `call_mcp_tool` 包装调用。
  - 实现按本地 Git 公共目录/非仓库根的项目归属判定、多根歧义回退全局、NTFS 重解析点/硬链接/保留名/敏感内容与损坏 YAML 保护、`ROOT_CONFLICT` 根标识校验。
  - 实现 16 KiB 有界两阶段目录分页（精确 80% 警告阈值 `13107`/`13108`、`STALE_CURSOR`）、`PreInvocation` 投递去重、工作区切换失效与投递中断恢复。
  - 实现基于 Win32 `LockFileEx`、`FILE_SHARE_READ` 句柄、`MoveFileExW(..., 0)` 与写后二次重读校验的并发安全写入及 `.tx-*` 孤儿恢复。
  - 实现带唯一 `trashId` 的同域回收站、版本化恢复、合并先写后软删规则与显式精确永久删除。
  - 补充 `tests/{host,read,index,write,trash,roundtrip}.rs` 共 19 项多进程集成测试、`docs/acceptance.md` 验收记录及贡献/安全/行为准则文档与模板。
  - 同步中英文 `README.md` / `README.en.md`（优先通过 Agent 维护记忆、权限限制与恢复说明、MITNC-1.0 源码可见声明）。
  - 注意：无 `VCRUNTIME140.dll` 精简 Windows 容器仍待验证。
- **真实 AGY 宿主实机验收与命名空间兼容修复**：
  - 安装至 `%USERPROFILE%\.gemini\config\plugins\cuenib\` 并通过 `agy plugin validate --strict`、`agy plugin list --json` 与 Desktop `GetAllPlugins` 发现。
  - 修复真实宿主将插件 MCP Server 命名为 `cuenib_cuenib` 导致 `PreToolUse` 跳过签发绑定的问题（`src/hook.rs`、`src/host.rs`、`tests/host.rs` 回归测试）。
  - 更新 `plugin/rules/AGENTS.md` 写入条件，明确支持主动保存明确且可复用的偏好、项目约定、纠错与已验证经验。
  - 完成真实 AGY CLI `1.6.4` 与 AGY Desktop `44.9.1` 双向同步、关联工作树召回、跨项目隔离、手改合并、软遗忘/恢复、默认拒绝、Turbo + 显式拒绝（`mcp(cuenib_cuenib/memory_write)`）及 Desktop 人工交互单次同意/拒绝弹窗实测。
- 项目正式定名为 Cuenib，中英文 README 采用「回笔」标志。
- 设计规格和实施计划统一使用插件标识 `cuenib`、命令 `cuenib hook` 和 `cuenib mcp`，以及记忆根目录 `~/.gemini/cuenib/`。插件未迁移或清理任何旧数据。
