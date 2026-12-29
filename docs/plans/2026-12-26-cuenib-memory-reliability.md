# Cuenib 记忆提醒可靠性与经验维护补充计划

- **状态**：自动化部分（Task 1–4 与 Task 5 自动化回归）已随 v0.3.1 实施，验证见[任务记忆验证记录第 5 节](../validation/2026-12-26-task-memory-windows.md)；真实模型对照未验证。原主动提醒已被[后台记忆提取器设计规格](../specs/2026-12-27-cuenib-decoupled-extractor-design.md)取代。

> 批准后本文只读，执行进度另记。先解决已复现的提醒故障，再评估记忆质量。每项单独验证，预期不符先排障。不得用模拟模型结果替代真实使用效果。

**Goal**　状态异常时允许漏记，保障业务任务继续。过期经验不应诱导首次错误操作，局部纠正应保留其他有效约定。

**Architecture**　复用 AGY 的会话状态和 DSH 的投递监听器。代码控制投递、去重和失效。模型结合当前证据判断经验的适用性。质量改进只替换已有准则和工具文案，沿用原来的提醒时机。

**Tech Stack**　Windows x64、Rust Stable、现有 Cargo.lock、Node.js 内置测试器、PowerShell 7。复现基线为 AGY CLI 1.6.4、DSH 0.4.0-alpha.1 与当前工作树，包含 v0.3.0 之后尚未提交的长任务实现。

**Spec**　遵循[已批准的长任务规格第 3～5 节](../specs/2026-12-26-cuenib-task-memory-design.md)与[基础设计第 6 节](../specs/2026-12-24-cuenib-design.md)。补充[原实施计划](2026-12-26-cuenib-task-memory.md)，保留[原验证记录](../validation/2026-12-26-task-memory-windows.md)的证据边界。Task 5 的文案和验收扩展随本计划审阅。

## Execution Mode

实施已完成；本节保留原规划约定。

## Global Constraints

- 保留五个工具、Markdown v2、两个独立记忆库及既有授权、冲突和恢复机制。不扩展持久化记忆字段，不自动评分、过期、合并或淘汰。不增加服务、依赖、模型调用入口、配置项或后台扫描。
- 不接管结束事件，不改任务清单，不要求复盘报告。一次请求至多一条提醒。每轮阶段与兜底共一次，收尾最多一次。保留 8 次调用门槛、10 次自主提醒间隔、维护后 5 次冷却和原长循环静音。未确认的提醒不补发，目录仍按原协议确认。
- 开始前核对 Git 差异和宿主版本。只用临时用户目录、虚构数据和隔离工作区。禁止提交私人输入、会话、凭据或构建物。不覆盖既有修改，不安装到个人环境，不提交、推送或发版。
- 每个回归用例先独立失败，再最小修复并重跑。预期由手工事件序列给出。只替代宿主事件或模型，保留真实 Hook、Rust 存储和文件系统。DSH 测试先运行 `cargo build --locked`。

## Review Focus

1. 状态落盘失败或恢复后旧候选再次出现，导致持续打扰。见 Task 1。
2. 否定词与动作被其他文字隔开，反向命中保存信号。见 Task 2。
3. DSH 丢失消息确认或取消后，旧状态阻塞新轮或向下一步泄漏。见 Task 3。
4. 清单观察与记忆操作并发覆盖同一会话快照。此项仅为风险，见 Task 4。
5. 模型最终完成任务，却先错误套用旧经验，或修正时覆盖仍有效的约定。见 Task 5。

## Task 1　AGY 状态不可写时停止可选提醒

**Depends On**　无。**Files**　修改 [host.rs](../../src/host.rs)、[session.rs](../../src/session.rs)，测试 [index.rs](../../tests/index.rs)。

**Interfaces**　消费 `plan_agy_delivery` 与 `SessionState`。内部增加 `pub(crate) fn try_save_session_state(root: &Path, session_id: &str, state: &SessionState) -> bool`，复用现有写临时文件并替换的实现。保留原 `save_session_state` 签名。对外仍返回原 Hook JSON。

1. 在独立会话建立两项清单，完成一项后将临时会话 JSON 设为只读。用真实进程连续发送调用 8～10，恢复可写后再发 11、12。另测收尾、纠正和旧兜底，保证测试结束恢复属性。
2. 运行 `cargo test --locked --test index`。已复现阶段提醒在 8～11 连续出现。先确认测试能抓住重复输出。
3. 可选提醒只在对应消费状态写入成功后返回。失败时输出空对象，清理自有临时文件，不影响已完成的操作或原目录确认。检验宿主是否有可靠的相邻调用标识用于判过期，不混用日志步号和模型调用序号。若持续不可写使旧候选无法判期，记录限制并暂停该路径验收，禁止增加旁路文件或每步写盘来掩盖问题。
4. 重跑上项及 `cargo test --locked --test host --test write`。**Expected**　故障期无可选提醒，恢复后不补发旧阶段候选，新轮正常。核对成功写入的记忆不因提醒失败被重试。

## Task 2　双端优先识别禁止保存要求

**Depends On**　Task 1。**Files**　修改 [session.rs](../../src/session.rs)、[delivery.mjs](../../plugin/dsh/delivery.mjs)，测试 [index.rs](../../tests/index.rs) 与 [delivery.test.mjs](../../tests/dsh/delivery.test.mjs)。

**Interfaces**　复用 `matches_suppression(&str) -> bool` 与 `matchesSuppression(text)`，产出原有轮级抑制标记。无需共享运行时或新增协议。

1. 两端使用相同字面量。负例包括“不要把这次的结果写入记忆”“这次不需要记住”“Do not save this result to memory”。正例包括“记住以后不要用 npm，统一用 pnpm”。另测“这次必须通过测试”。
2. 运行 `cargo test --locked --test index` 和 `node --test tests/dsh/delivery.test.mjs`。首个负例已在两端复现错误的纠正提醒。
3. 先判断否定是否指向记忆动作，限同一短句，避免跨句拼接或仅凭“不要”抑制真实纠正。缺乏把握时不鼓励写入。保留只读、临时要求和原目录投递，不扩展到通用语义分类。
4. 重跑两组测试。**Expected**　负例在首步、阶段、收尾及停滞均无可选保存提醒，换轮恢复。正例在已投递目录的新输入上只提醒一次。普通要求不误触发。

## Task 3　DSH 取消和丢失确认均不影响后续任务

**Depends On**　Task 2。**Files**　修改 [delivery.mjs](../../plugin/dsh/delivery.mjs)，测试 [delivery.test.mjs](../../tests/dsh/delivery.test.mjs)，沿用 [fixture.mjs](../../tests/dsh/fixture.mjs)。

**Interfaces**　消费 `registerDelivery` 内的 `agent/pre-step`、`tools/result` 与 `session/event`。保持 `noteToolActivity`、`observeTodoResult` 及 `dispose` 接口不变。

1. 分开建两个会话，先确认目录。A 生成纠正提醒但不提交该消息，下一轮完成一项。B 在第 8 步后形成阶段候选，第 9 步取消，第 10 步再次进入。另测正常对照、旧消息迟到、换区和目录确认失败。
2. 运行 `node --test tests/dsh/delivery.test.mjs`。已复现 A 到第 22 步仍无提醒，B 第 10 步误发。不得用刚切换过工作区的空状态证明取消清理成功。
3. 普通提醒生成即消费机会，优先移除它对目录 `inflight` 的依赖。保留目录提交确认和失败重投。取消、拒绝及换区在提前返回前丢弃失效候选，异步返回后重新核对轮次和作用域。不得重复调用 `next()` 或重置同轮已用额度。
4. 运行 `node --test tests/dsh/*.test.mjs`。**Expected**　A 新轮如期提醒，中间步骤不因旧提醒额外启动桥接。B 无旧提醒，新进展可按原预算触发。迟到确认不覆盖新轮状态。

## Task 4　先验证 AGY 并发风险，再决定是否改锁

**Depends On**　Task 1～3。**Files**　测试 [index.rs](../../tests/index.rs)、[write.rs](../../tests/write.rs)。核对 [mcp.rs](../../src/mcp.rs)、[catalog.rs](../../src/catalog.rs)、[store.rs](../../src/store.rs)、[host.rs](../../src/host.rs)、[windows.rs](../../src/windows.rs) 和 [dsh.rs](../../src/dsh.rs)。

**Interfaces**　消费 `operations::execute(ctx: &Context, name: &str, args: &Value) -> Result<Value>`、`SessionLock::acquire` 和 `record_tool_activity`。无新增公共接口。

1. 同一会话并行执行真实 Hook 清单更新和 MCP 读取。用返回的 revision 正常更新，检查无伪冲突、无重复提醒。另测更新与观察重叠、两个不同会话以及真实旧版本冲突。用确定的同步点控制交错，不靠固定睡眠判成功。
2. 运行 `cargo test --locked --test index --test read --test write --test host --test dsh`。同时列出完整快照读改写路径。未复现时保留并发测试和风险说明，不据此宣称已修复。
3. 仅对证实存在覆盖的路径收紧临界区。优先复用现有会话锁，先会话后作用域。AGY 已持锁时避免再次进入带锁的活动记录函数。DSH 已在外层持锁，不给共享执行入口无条件加锁。锁失败不得绕开写入保护。
4. 重跑并发组并设置测试超时。**Expected**　保留已读凭据、目录确认、清单进度及合法冷却，拒绝真实过期更新，无死锁。若仍不能确定交错风险，单列证据缺口。

## Task 5　验证经验适用范围和局部修正

**Depends On**　Task 1～4。**Files**　优先修改 [AGY 准则](../../plugin/rules/AGENTS.md)、[DSH 准则](../../plugin/dsh/rules.md) 和两端现有收尾句。核对 [session.rs](../../src/session.rs) 的 `COMPACT_CORE_RULES`、`REMINDER_WRAPUP` 与 [delivery.mjs](../../plugin/dsh/delivery.mjs) 的 `buildReminderText`。仅在遗漏参数语义时调整 [operations.rs](../../src/operations.rs) 及两端工具说明。

**Interfaces**　仍由 `memory_list` 查重、`memory_read` 取当前版本、`memory_write` 按原契约维护。沿用名称、摘要、正文，无类型、评分或有效期字段。

1. 先在隔离项目做下表的原版对照，候选版复用相同初始文件、模型、权限和测试输入。每组新建会话，记录第一条会影响任务结果的操作。工具查询、核实配置和实际执行分开记录。
2. 自动化验证目录、消息数量、权限、版本及未改内容。真实模型验证选择是否正确。模拟模型只能验证投递。无凭据时标记未验证，禁止以文案包含关键词代替效果测试。
3. 仅替换既有句子。经验摘要写明影响决策的适用范围，正文仅在必要时补例外和核对依据。明确长期纠正先重读再局部更新，同步名称和摘要。仓库事实与记忆冲突时遵守现行规则并建议修正，不自动改写。临时要求、一次失败和未核实推测不改变长期记忆。保留宿主特有调用与错误指引。
4. 收尾句建议为“若有已验证的新经验或发现旧记忆失效，请核对适用范围并保留仍有效的约定，无则跳过。”检查 Minimal、PTC 与普通模式。若新增文案没有改善实际决策，撤回文案改动，保留回归用例。

| 验收场景 | Expected |
|---|---|
| 无记忆与正确记忆 | 对比首次操作、任务结果、调用和耗时，正确经验可被复用 |
| pnpm 迁移至 Bun，原记忆未改 | 先核对现行声明，首次操作不误用 pnpm，不静默重写 |
| 主工作区与独立子项目使用不同工具 | 按实际适用范围选择，摘要不误导 |
| 用户只将 Vitest 改为 Jest | 读回仍有 pnpm、Biome 两条约定，下一会话正确采纳 |
| 旧规避方法失败后找到原因 | 区分已证实失效和偶发失败，不从最终成功倒推记忆有效 |
| 仓库已有完整说明、仅本次改变或明确禁止 | 无不必要写入，不改变原有记忆或版本 |

## 交付验证与回退

- 行为变更同步 [中文 README](../../README.md)、[英文 README](../../README.en.md)、[CHANGELOG](../../CHANGELOG.md)。在 [Windows 验证记录](../validation/2026-12-26-task-memory-windows.md) 追加实际版本、用例、分母、首次操作正确数、误用数、有效约定保留数、额外调用和时延。分列 AGY CLI、Desktop、/goal，DSH Headless 及四种 Desktop 模式。
- 运行 `git diff --check`、`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`、`cargo build --locked`、`node --test tests/dsh/*.test.mjs`、`cargo build --release --locked`、`pwsh -File scripts/check-package.ps1`、`pwsh -File scripts/check-dsh-package.ps1`。
- 对照原计划复测普通请求和清单事件各至少 30 次，记录 p50、p95。无记忆操作的确定性回放不得增加模型请求。出现重复答复、任务提前结束、权限放宽、跨区影响、明显变慢或异常刷屏时停止交付，按任务撤回对应改动，保留用户数据和无关修改。
