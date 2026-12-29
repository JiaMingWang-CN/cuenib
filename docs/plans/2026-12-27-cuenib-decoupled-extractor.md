# Cuenib 后台记忆提取器实施计划（轻量化版）

- **状态**：首版与双轨触发均已实现；验证见[首版验证记录](../validation/2026-12-27-decoupled-extractor-windows.md)与[双轨验证记录](../validation/2026-12-28-dual-track-extractor-windows.md)。2026-12-29 重构（见[双宿主记忆重构计划](2026-12-29-cuenib-memory-refactor.md)）已以统一 `CollectedTurn` + 本地文件队列 + 两步滚动总结取代双轨/20 步/快照触发机制（随 v0.4.0 发布）。
- **交付与复查**：[§6 新增任务](#dual-track-plan)已按 [Spec §7](../specs/2026-12-27-cuenib-decoupled-extractor-design.md#dual-track-spec) 实施；§0–5 的旧清单保留供查阅，未勾选不代表需要重做。沿用 §0 的隔离与改动保护、§5 的质量门禁。
- **首版交付目标**：在现有 Windows 单二进制与双宿主插件中接入可选后台提取。用本地证据验证数据边界、并发行为、主循环延迟和发布包。本文是实施与验收清单，不代表已完成的工作。
- **首版执行顺序**：先确认产品取舍和宿主可用字段，再完成配置、输入、提交、宿主接线与验包。每步先写失败用例，最小实现后复跑。只有宿主接线通过才移除旧提醒。

## 0. 决策与基线

| 实施前需确认的变化 | 修订稿建议 |
|---|---|
| 升级后的默认行为 | 仅显式开启才外发，未配置不自动写入，五工具照常可用 |
| 数据范围 | 对话、项目及全局目录和选中正文可能发给配置的服务，后台仅可创建和更新。软遗忘、永久删除和恢复仅由用户明确要求主 Agent 执行 |
| 轻量化边界 | 仅跟踪当前连续区段，最多 64 个未处理定位符。切换、退出、溢出和长时间失败可能遗漏 |
| 显式遗忘优先 | 同宿主同会话作废旧快照。保护代号更新失败时受保护的遗忘报错，避免错误报告成功 |

- [ ] 核对 `git status --short`、`git diff`、`git diff --cached` 和未跟踪文件。保留现有 `eager_summary`、精简目录和其他用户改动。不得整文件暂存混合差异。提交前逐块核对暂存差异，不自动提交未跟踪文档、构建产物或个人数据。未经本次授权不推送、打标签或发布。
- [ ] 以 Cargo.toml / Cargo.lock、实际 Node 和宿主版本为准。实施前基线为 cuenib 0.3.3、Rust 2024 / 1.89、windows-sys 0.101、rmcp 3.17.0，ureq 当时尚未锁定；实施后锁文件已纳入 ureq 3 与 url 2。新增依赖先核对目标版本文档、MSRV、TLS 和代理能力，更新后提交锁文件。
- [ ] 所有测试与基准在独占临时 USERPROFILE / HOME 下运行，应用启动前清除真实凭据和代理，HTTP 只用本地 loopback 和假密钥。记录原有失败项和 Hook 延迟。
- [ ] 用隔离合成会话确认 AGY 首调用和 Stop 的会话、项目、输入、transcript 路径、稳定步骤、文件追加顺序及子代理标识；确认 DSH 主会话判定、消息 ID、完成事件及实际工具载荷。模拟相同输入连续出现、消息压缩和项目中途切换。无法证明某轮归属或完成时跳过该轮，不降级为全量历史扫描。
- [ ] 在 Windows 上先验证 DSH 独立 stdin 快照的父进程退出、断管、无窗口和 EOF，确认 AGY 不继承管道。先解决传输问题，再接模型。不得回退到共享输入文件。

## 1. 配置、自检与 HTTP 客户端

对应 Spec §3。修改 `Cargo.toml`、`Cargo.lock`、`src/{lib,main}.rs`，新增 `src/extractor/{client,mod}.rs`、`tests/extractor_client.rs`。优先用 ureq 3 关闭默认特性、启用 rustls 和 json，以实际锁定版本验证。保持单二进制，不引入 OpenSSL DLL。

- [ ] 先在临时目录重现已知问题。仅有 config.json 时，现有 PreInvocation 返回 ROOT_CONFLICT。新增 `extractor check` 复用 v2 初始化，自检后再放配置的路径可用。非空无标记、损坏标记、联接、符号链接和硬链接均不得被自动修复或覆盖。
- [ ] 区分 disabled、invalid 和 ready。校验显式启用、provider、modelName、密钥与 env 名称、1–64 轮、HTTPS 和精确回环例外。测试根 URL、前缀、完整路径及尾斜杠、伪回环主机、用户信息、查询串、片段、跨端点重定向。断言拒绝时没有第二次请求。
- [ ] 用录制请求的 loopback 验证 DeepSeek 默认地址、空值不传思考参数、none 禁用及其余支持值；Chat 的字符串与文本块、Responses 的 instructions/input/stream 和两种输出位置。逐项核对 Spec §3.1 的请求和解析，非 DeepSeek 忽略 reasoningEffort 并告警。
- [ ] 覆盖 401/403、429/5xx、超时、超限、length、incomplete、仅 reasoning、空白、非法 JSON。自检默认零联网，ping 仅发送一次合成探测。检查 stdout、stderr、日志、异常消息和轮转文件都不含明文、服务端回显或输入。
- [ ] 更新 CLI Usage，预留 `extract` 和 `extractor check [--ping]`，只暴露实际用到的接口。测试优先走真实 CLI，私有逻辑用模块单测。

验证命令为 `cargo test --locked --test extractor_client` 和 `cargo clippy --locked --all-targets -- -D warnings`。

## 2. 轮次边界、快照和进度

对应 Spec §4、§5.1。新增 `src/extractor/context.rs` 和 `tests/extractor_e2e.rs`，扩展 `src/extractor/mod.rs`、`src/host.rs`。先用固定输入验证，再接真实事件。

- [ ] 定义最小字段。区段包含宿主、会话、规范化项目、唯一代号、配置目标指纹和遗忘代号。定位符包含稳定轮次 ID、顺序、来源锚点和资格判定。快照限定截止 ID。进度包含区段、实际处理位置、剩余标志、失败时间和结果。不得保存对话、密钥或提示词。JS 和 Rust 用同一个公开合成样例核对哈希、编码、字段和缺省值。
- [ ] AGY 只存范围和摘要，使用 serde 默认值兼容旧会话。DSH 仅在内存索引已观察的轮次，通过 stdin 交付 ≤ 256 KiB 的单帧快照。验证错项目、错会话、错代号、重复、乱序、截断、超长、额外帧被拒绝。两个子进程交错读取时各自只收到对应快照。
- [ ] 进程入口先固定 HostKind。非阻塞 ExtractLock 下复核进度、去重、读有界输入、构建批次。进度原子替换。用屏障控制两个进程的先后，测试锁忙立即退出 0、零 HTTP、零进度覆盖，下一有效轮仍可补提。
- [ ] 对 AGY / DSH 共用以下断言，直接检查外发载荷、处理位置和本地文件，包括重启与失败路径。

| 场景 | 必须观察到的结果 |
|---|---|
| 同会话 A → B → A、无工作区、项目中途变化 | 只含当前连续区段，不按 cwd 追认历史，无工作区不能写 project |
| 前五轮中一轮禁存，第六轮有效 | 第六轮首次达到阈值。禁存原文、助手和工具均不在任何请求中 |
| 禁存指令位于长输入末尾，前导区、重启、回退 | 完整判定早于裁剪。重放或回退不会恢复被排除内容 |
| 文件截断、替换、追加、ID 丢失、重复用户文本 | 不扫描旧历史，不越过截止轮次，定位不明时放弃 |
| 多轮超过 24 KiB、单轮超长中文、转义、4 KiB 前导区 | 多轮分批无越过，单轮保留首尾并计数，摘要和分隔符计入字节，UTF-8 完整 |
| 64 轮积压、锁忙后无新轮、冷却跨进程 | 状态有界，溢出可诊断，未处理不假报成功，冷却后只在新有效轮补评估 |
| 配置关闭、重新启用、更换服务 | 旧材料不发往新端点，不补发禁用期间的对话 |

验证命令为 `cargo test --locked --lib` 和 `cargo test --locked --test extractor_e2e`。时间相关测试用可控时钟或预置过期状态，不引入生产环境跳过冷却的开关。

## 3. 两阶段决策、提交和遗忘保护

对应 Spec §4.4、§5.2–5.3。修改 `src/{catalog,store}.rs`、`src/extractor/mod.rs`，扩展 `tests/{extractor_e2e,write,trash}.rs`。沿用现有返回类型和错误码，新增接口仅限 crate 内部。

- [ ] 从 catalog 复用共享读锁扫描和安全读取，附 mtime 及内存 ReadStamp，不改公共 Entry。store 共用校验和提交代码，后台显式传入读证明，create 无证明只能新增。后台仅接入写入接口，不新增遗忘或恢复入口。主工具仍使用原会话证明。
- [ ] MCP 与 DSH 工具入口已持 SessionLock。显式遗忘在该锁内按规格更换代号，不递归获取锁。后台每个提交动作先取 SessionLock 再取 ScopeLock，校验代号和 revision + instance。用真实并发请求证明模型等待期间主工具仍可读写。
- [ ] Pass 1 提示词只列 `needRead` 和 `create`，Pass 2 仅列 `create` 和 `update`，均允许空动作。Rust 动作类型仅定义创建和更新，写入前对整批执行严格字段、权限和预算校验。模型不得选择文件路径、工作区或提交证明。分开处理模型违规、存储冲突、基础设施失败和失效快照。
- [ ] 用真实进程、NTFS 锁、可暂停的 HTTP 响应和合成目录完成下表。所有场景核对磁盘、请求次数、游标、日志和主会话状态。

| 场景 | 期望 |
|---|---|
| 20 条 project + 120 条 global、项目本身超限、相同 mtime | 100 条且 ≤ 16 KiB，project 优先、mtime 降序、ID 决胜，省略提示计入预算 |
| 纯创建、空动作、直接 update、混合 create 与 needRead | 纯创建和空动作只请求一次。直接修改转入读取，第二轮返回完整动作集 |
| 全部缺失、部分缺失、正文超 32 KiB、越界引用 | 全无效时保留合法 create，不发第二次请求。未完整读取的条目无修改权限 |
| 目录、正文和错误响应分别植入假密钥 | 两次请求的模型输入、日志、诊断及新记忆均不含假密钥，鉴权头单独检查 |
| 超 8 个引用、超 10 个动作、重复目标、无工作区写项目 | 违规整批零写入，保留位置并冷却 |
| 两阶段分别测试 `soft_forget`、`delete`、`restore`、夹带 `permanent` 或 `trash` 字段，混入合法写入 | 整批零写入，活跃记忆和回收站不变，不推进游标，冷却 60 秒。Pass 1 违规不触发 Pass 2 |
| 用户明确要求主 Agent 遗忘和恢复 | 既有五工具权限与读证明校验保留，软遗忘后可按原流程恢复 |
| Pass 2 已读 A、B，暂停响应，主工具修改 A，再返回更新 A 和更新 B | A 冲突跳过，B 正常更新，记录跳过数并推进。另测同内容替换文件导致 instance 变化 |
| 同会话遗忘发生在派发前、HTTP 期间、首次提交后 | 旧区段及前导区失效，过时代号不能再创建或修改；遗忘轮不会进入下一批。验证代号写失败 |
| 其他会话删除、锁超时、根冲突、作用域拒绝、提交后验证失败 | 分别走 NOT_FOUND 和规格错误矩阵，不能把 I/O 失败当缺失，存储故障中止后续写入 |
| A 落盘后 B 失败、进度写入失败、再次派发 | 重新扫描并规划，已有 A 不重复创建，不自动改名，不回滚用户修改 |
| HTTP 失败、错误 JSON、截断、日志超过 256 KiB | 不推游标，60 秒冷却，轮转保留一份，日志错误不阻断宿主 |

后台执行前后对比 `sessions/` 文件清单和主会话 `last_read`、`delivered_digest`，不得出现临时工具会话或后台投递变更。验证命令为 `cargo test --locked --test extractor_e2e --test write --test trash`。

## 4. 双宿主接线与主 Agent 规则

对应 Spec §2、§4。涉及 `src/{hook,session,host}.rs`、`plugin/hooks.json`、`plugin/rules/AGENTS.md`、`plugin/dsh/{bridge,index,delivery}.mjs`、`plugin/dsh/rules.md` 和实际受影响的 locale。保留 `src/dsh.rs` 协议和 `buildCleanEnv`。

- [ ] AGY 新增扁平 Stop。核对 NO_TOOL_CALL、取消、错误、子代理、重复 Stop、清单完成和长循环。通过进程启动计数验证缺配置、禁用、无效、冷却、未达阈值均无提取子进程。慢服务器停留 2 秒时，Hook 仍返回空对象，父进程退出后 200 ms 内管道 EOF。
- [ ] DSH 增加 serial 事件测试夹具。覆盖正常结束、缺事件、延迟答复、重复事件、下一轮首步回退、取消和项目切换。同一轮最多完成一次评估，绝不混入下一轮用户文本。模拟断管和 spawn 失败，验证无未捕获异常、不等待网络、不修改停止决策。
- [ ] 验证 dsh 进程仍拿不到宿主密钥，extract 只新增声明变量和允许的代理。测试读配置的四类工具和路径变体，保留普通 Markdown 访问和既有直写保护。
- [ ] 双端验证纠正提前触发、显式维护整轮排除、读工具或失败不视为维护。回归首次和增量目录、16 KiB、eager_summary、needsRead、summaryStale、ROOT_CONFLICT、IO_ERROR。
- [ ] 通过上述测试后清理五类提醒、空目录保存提示和只服务旧提醒的状态逻辑。保留识别纠正、禁存、完成与长循环所需信号。统一双端规则与精简规则，允许自主 list/read。

扩展 `tests/{index,host}.rs`，新增 `tests/extractor_agy.rs`，更新 `tests/dsh/{fixture,delivery.test,tools.test}.mjs` 并新增 `tests/dsh/extractor.test.mjs`。先运行 `cargo build --locked`，再运行 `cargo test --locked --test extractor_agy --test index --test host --test dsh` 和 `node --test tests/dsh/*.test.mjs`。

## 5. 发布包、性能和说明

- [ ] `scripts/check-package.ps1` 校验 Stop、无新增高频读 Hook、PE 导入无 libssl/libcrypto/openssl、隔离空根自检和 AGY 插件严格校验。DSH 的 `scripts/check-dsh-package.ps1` 与 `tests/dsh/package.test.mjs` 用解压包验证读拦截、环境隔离、未启用零提取进程和 stdin 快照。
- [ ] `scripts/measure-hook.ps1` 对照同机基线，每组至少 30 次，报告 P50/P95、采样规模、读取字节和提取进程数。覆盖禁用、启用未触发、触发且服务慢、长历史但相同新增量。用读取范围证明历史增长不导致全量扫描。DSH 记录 serial 回调返回时间，区分后台请求耗时。出现超时、等待网络或随历史全量增长时先修复。
- [ ] 同步 `README.md`、`README.en.md`、`CHANGELOG.md`、`SECURITY.md`、`AGENTS.md`。说明升级差异、自检后配置、显式启用、外发范围、env 推荐、Shell 边界、后台仅创建和更新、遗漏和显式遗忘保护范围、优先通过 Agent 维护名称/摘要/正文。规格生效后再更新旧技能和任务提醒文档的取代导航。
- [ ] 执行以下门禁，逐项记录退出码和未测原因。核对完整差异、锁文件、第三方许可及未跟踪文件。不得把本计划的预期当作通过记录。

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked
cargo build --release --locked
node --test tests/dsh/*.test.mjs
pwsh -File scripts/check-package.ps1
pwsh -File scripts/check-dsh-package.ps1
pwsh -File scripts/measure-hook.ps1 -Iterations 30
```

- [ ] 在 `docs/validation/` 记录 AGY Desktop、AGY CLI、DSH alpha.1、alpha.2、alpha.3、rc.1 各自的实机结果或未验证原因。先使用本地合成服务确认事件、项目绑定、回退和停止行为。仅在另获授权后使用真实 DeepSeek、OpenAI Chat、OpenAI Responses 验证合成材料的提取、更新、禁存和越权动作拒绝情况。离线测试通过不代表线上召回达标。

<a id="dual-track-plan"></a>

## 6. 新增任务：双轨触发（2026-12-28）

**任务状态（已完成）。** 目标为 AGY Desktop / CLI 和 DSH 在一次输入的长任务中也能增量提取。普通对话仍按 `intervalTurns`（默认 5 轮）。按 Spec §7.3 分宿主核实完成数后应用以下规则：单轮完成 ≥ 5 步时在正常轮末提取，每完成 20 步中途提取，结束只补剩余。完整规则见 [Spec §7](../specs/2026-12-27-cuenib-decoupled-extractor-design.md#dual-track-spec)。无需改用户配置、重装插件或重新实现首版。各任务按 A → B → C → D → E 顺序完成，验证结果见[双轨验证记录](../validation/2026-12-28-dual-track-extractor-windows.md)。

### A. 固定首版行为，先复现

- [ ] **先核实宿主计数语义。** 分别为 AGY Desktop、AGY CLI 和各支持的 DSH 版本记录一组匿名事件时间线，列明轮次身份、原始编号、决策去重依据、完成证据、插件可见时机、预期累计完成数及内容截止位置。标出支持轮内检查、仅轮末计数、仅对话轨或未验证。复用现有宿主入口，不把原始编号传给共享阈值判断。后续宿主沿用这份验收清单，本次不做预接入。

- [ ] 核对当前工作区、未跟踪的提取器源码与测试，保留已有修改。先读 Spec §7 和首版 §3–5 的共用约束。在独占临时 USERPROFILE / HOME / DSH_HOME 内使用合成材料与本地 loopback，禁止复制真实会话、密钥与记忆。先构建当前 Debug 供 Node 夹具使用。
- [ ] 在 `tests/dsh/extractor.test.mjs`、`tests/dsh/fixture.mjs` 构造 1 条真实用户消息、若干宿主注入、8 个完成步骤、7 次 run_code、29 次内部工具调用，正常结束。输入不包含纠正词，不完成清单。记录首版零派发，预期改为轮末一次。补 AGY 等价用例到 `tests/extractor_agy.rs`。
- [ ] 对具备中途检查能力的宿主保持轮次打开，取得第 20 次决策完成的可靠证据后，在发送任何终止事件前断言已派发前 20 步。首版只置长循环标志，应先看到此断言失败。用实际宿主事件结构核对 AGY 调用基数、DSH 步骤完成与助手正文时间线，区分一条消息、一步和一次工具调用。不可仅靠构造的扁平文本夹具认定实机支持。

### B. 先实现增量位置与去重

- [ ] 重点阅读 `src/extractor/context.rs` 的轮次定位符、`read_agy_turn_from_locator`、`parse_dsh_snapshot`、`build_prompt_window`，以及 `src/extractor/pipeline.rs` 的 `run_extract_cli`、`execute_batch`。依 Spec §7.4 最小扩展，保留单份进度和现有锁，逻辑轮与片段分开计数。AGY 的续片不能继续假设每段都含新的 USER_INPUT。新增字段使用兼容默认值，若扩展 DSH 提取快照，须同步生产者、解析器与夹具。
- [ ] 快照冻结后才可派发。用同一份合成向量验证 JS/Rust 的区段、逻辑轮、片段序号、截止锚点和剩余标志。验证旧会话反序列化、旧进度迁移、重复或乱序片段、过期区段、截止之后追加内容、超预算留尾和唯一片段重试。不得把已确认的增量放回新材料。
- [ ] 在 `tests/extractor_e2e.rs` 使用真实进程与可暂停的 loopback 服务，检查两次请求的实际区块、已确认位置、HTTP 次数和磁盘结果。每个区间放唯一合成标记，分别检查新增区和只读区，禁止只看最终文件是否存在。

### C. 接入两个宿主

- [ ] **AGY**：在 `src/hook.rs` 的 `observe_agy_extractor_pre_invocation`、`handle_stop` 和现有派发路径替换 `invocationNum >= 10` 的单一标志判断。复用正常收尾与中途共用的资格、进度、锁和调度逻辑。按输出证据去重计数，禁止直接使用 `invocationNum` 或固定加一。冻结最近一次可验证完成的 JSONL 末端，用稳定文件与步骤锚点校验。中途不得消费活动轮，轮末才能关闭。释放锁后再启动独立进程。
- [ ] **DSH**：在 `plugin/dsh/delivery.mjs`、`plugin/dsh/extractor.mjs` 替换 `LONG_LOOP_STEP_THRESHOLD = 12` 与只置标志的 `noteLongLoop`。将可重复的中途检查与一次性轮末关闭分开。验证回调和持久化事件的先后顺序，禁止直接使用 `step`、`step - 1` 或工具数量。按真实事件验证完成位置，避免每步复制全部历史。保留 serial 停止观察、漏事件首步回退、异常清理、独立 stdin 和 256 KiB 上限。
- [ ] 复用原有纠正、清单完成、显式维护、抑制与冷却信号。中途与结束共享去重，严禁把旧的主 Agent 写入提醒、读 Hook、额外模型协议或后台软删带回。修改限必要文件；不得更改 `src/dsh.rs` 主桥协议、AGY MCP 加载设置和 `buildCleanEnv`。

### D. 双端必测矩阵

下表中的步数均为按宿主映射后确认的完成数。完整双轨用例只对具备该能力的路径断言；其他路径须验证对应降级行为，不得算作完整通过。下表基于空进度、默认配置、无额外信号、足量预算、各步有可用材料、上一批已及时确认。一次派发指一次有效增量批次，Pass 2 不另算派发。另记录实际子进程次数和 HTTP 次数。用同步屏障控制完成顺序，不以固定等待猜测成功。

| 合成输入 | 预期派发及新增材料 |
|---|---|
| 不同事件序列表达相同的 5 次完成决策 | 分别构造 AGY 和 DSH 夹具，允许起始编号不同、一项决策写多条记录。两者均只在轮末派发一次 |
| 编号跳到 20 或 21，但只验证了 4 次完成，另有重试、重复、流式输出和工具子调用 | 不按编号差补步，不触发中途或 5 步收尾。相同编号在新一轮重新计数 |
| 只有轮末能确认 21 次完成；只有轮末且无法确认总数 | 前者轮末 1 批且中途 0 批。后者单轮不因步骤派发，5 个有效短轮仍正常累计。分别验证纠正、清单触发 |
| 5 个普通短轮，每轮 1 步 | 仅第 5 轮结束派发，包含全部 5 轮。改 intervalTurns 为 3 后第 3 轮派发，步骤门槛仍是 5 和 20 |
| 1 轮分别完成 4、5、8、19 步 | 独立用例分别为 0、1、1、1 批。第 5 步后继续执行不能提前派发。8 步实机回归不得按 29 次工具计步 |
| 1 轮完成 20 步后结束；另一轮第 20 步后继续 | 前者总计 1 批，后者在轮末之前已派发 1–20。重复回调、随后相同截止 Stop 不重复 |
| 21、40、41 步分别结束 | 2、2、3 批。41 步的区间为 1–20、21–40、41。不能漏掉最后 1 步 |
| 1 轮完成 93 步 | 1–20、21–40、41–60、61–80、81–93，共 5 批。原用户输入只在首批新增区出现 |
| 已累积 4 个短轮，再进入一个 21 步长轮 | 第一次包含 4 个短轮和 1–20，末次只补 21。下一短轮从 1 轮开始累计 |
| 纠正、清单完成、轮数、步骤阈值同时命中 | 同一截止只派发一次。查询和失败不会误判为显式维护 |
| 前一批慢响应、锁忙、断管、启动失败、冷却后重试 | 不阻塞主循环。未确认范围不丢，下一有效机会按实际进度补提。无新事件不空转 |
| 禁存指令位于超长输入末尾，子代理，首个检查点前取消或失败 | 零外发。重复停止、下一轮回退和重启不复活该轮 |
| 20 步已成功，随后取消、拒绝或显式维护 | 不再派发余段，下一轮不回放。显式遗忘后旧代号不能再提交 |
| 项目 A → B → A、关闭再开启、模型端点切换、历史截断或压缩 | 新区段无旧项目或旧目标材料。无法定位时安全跳过并明确报告 |
| 一批预算不足、一次模型响应为空动作、Pass 2 更新 | 分批只确认实际处理范围；空动作确认成功；冲突、敏感内容、越权动作仍按首版矩阵处理 |

### E. 复审与交付

- [ ] 定向执行 `cargo test --locked --lib --test extractor_agy --test extractor_e2e --test host --test index`，再 `cargo build --locked`、`node --test tests/dsh/extractor.test.mjs tests/dsh/delivery.test.mjs`。复查跳步、无重复、无漏尾、冷却、显式遗忘、取消和主会话隔离。
- [ ] 按 §5 跑完整门禁及双包隔离验收。扩展基准，对比普通步骤、检查点、末步、长历史和慢 HTTP，记录 P50/P95、实际读取量、进程数及请求次数。确认无新增常驻服务、无逐步全量扫描。
- [ ] 同步双语 README、CHANGELOG、SECURITY。说明计数、额外调用成本、取消后不可撤回已发内容、禁用与显式维护行为、预算和补提限制。保留默认 Lazy 及 Eager 兼容性。
- [ ] 在 `docs/validation/` 新增双轨验证记录，列出首版失败证据、修复后区间、命令结果、宿主版本及未实测项。使用合成任务分别验证 AGY Desktop / CLI 与支持的 DSH 版本，只有实际观察到轮末前派发才标记中途提取通过。没有当次授权不调用真实外部模型、不动本机安装、不推送或发布。
