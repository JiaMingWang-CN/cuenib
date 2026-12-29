# Cuenib 长任务记忆提醒实施计划

- **状态**：已批准（2026-12-26），已随 v0.3.1 实施；验证见[任务记忆验证记录](../validation/2026-12-26-task-memory-windows.md)（未覆盖全部 DSH 模式）。其中写入提醒与空目录保存提示已被[后台记忆提取器设计规格](../specs/2026-12-27-cuenib-decoupled-extractor-design.md)取代。
- **依据**：[设计规格](../specs/2026-12-26-cuenib-task-memory-design.md)
- **目标**：在已有模型请求中及时提示高价值经验。业务结果、正常退出和最终答复优先。提醒本身不创造新请求。

## Execution Mode

建议由一位实现者按顺序完成各步。先跑原版，再做单端最小改动。每步先补可失败的测试，观察预期失败后实现，重跑至绿。分别记录自动化、模拟模型、真实模型结果。无需单独建框架、进度文件或常驻进程。

## Global Constraints

- 核对工作树、锁文件及宿主版本。保留已有写入提示修复。用独立临时用户目录和测试工作区，实机沿用独立测试账户约定。禁止使用个人记忆、生产项目或真实部署凭据。
- 沿用 Rust Stable、DSH 原生 ESM 和现有测试器。只扩展两端的提醒状态、事件匹配与测试。无新增公共 API、运行依赖、常驻提示段落或单独复盘工具。
- 不注册结束续跑，不主动调用模型或写记忆，不修改清单、用户输入、权限或工具返回。出现降级时只放弃新增提醒。不得绕过原安全校验。

## Interfaces

| 入口 | 观察与投递契约 |
|---|---|
| AGY [hooks.json](../../plugin/hooks.json)、[hook.rs](../../src/hook.rs) | 增加精确匹配 `^update_steps$` 的 `PostToolUse`。只读工具结果，正常输出空对象，不返回审批意见。沿用 `PreInvocation` 投递 |
| [host.rs](../../src/host.rs)、[session.rs](../../src/session.rs) | 扩展 `SessionState`，缺失字段安全默认。复用 `record_tool_activity`、`plan_agy_delivery` 和 `confirm_delivery`。区分已提醒、成功维护和目录确认 |
| DSH [index.mjs](../../plugin/dsh/index.mjs)、[delivery.mjs](../../plugin/dsh/delivery.mjs) | 现有 `tools/result` 清理之后识别成功的 `todo_write`。沿用会话 WeakMap 和 `agent/pre-step`，不改 `next()` 调用次数、返回决定和目录确认路径 |

## 实施步骤

### 1. 固化事件样本和无干扰基线

- 在 [tests/index.rs](../../tests/index.rs) 与 [delivery.test.mjs](../../tests/dsh/delivery.test.mjs) 构造无私人数据的两项清单。复用 [现有 DSH 夹具](../../tests/dsh/fixture.mjs)，只在缺少真实事件结构时增补。
- 以安装版本核实工具参数路径、成功与错误表示、主会话身份、重复调用标识和轮界。重放“进行中与待办 → 已完成与进行中 → 全完成”，并捕获一次失败更新。缺少可靠身份或结果的路径只跑旧逻辑。
- 记录短问答、无清单长任务、连续更新清单、真实纠正四组原版结果。保存脱敏计数和时延，不提交会话文件。先跑 `cargo test --locked --test index`、`cargo build --locked`、`node --test tests/dsh/delivery.test.mjs`。

### 2. AGY 先跑通一条完整路径

- 用真实 `cuenib hook` 子进程回放。先断言观察回调无内容、下一自然调用恰好收到一句、随后不重复。验证无关工具不启动新增进程。用严格插件校验和实际加载分别检查匹配器。
- 在现有会话状态中实现规格第 3、4 节的清单基线、高水位、候选合并与冷却。按调用序号比较，禁止每步重写整个会话状态。只保存必要变化，避免用过期快照覆盖目录确认、已读版本和绑定状态。
- 仅在可确认的新输入上判断明确纠正，排除负向要求，不记录原文。新分支失败时继续原流程。检查同轮重复首调用、缺字段、项目切换、子代理与并行工具返回。
- 运行 `cargo test --locked --test index --test host --test write`。重点保留只读不静音、成功写入后旧兜底不重复、权限拒绝和读版本保护。

### 3. DSH 复用相同验收用例

- 在原有结果监听器中增加清单观察，按 agent、会话和活动轮绑定。使用已确认的成功结果。确保直接调用与 `run_code` 路径不会重复计数。仅观察到外层 `run_code` 时不得解析代码猜测内部动作。
- 在既有消息拼接点统一择一，保留末位投递、PTC 调用说明、Minimal 规则兜底和已提交消息确认。取消、卸载、会话切换时不得遗留监听器或跨轮投递。
- 运行 `cargo build --locked`、`node --test tests/dsh/*.test.mjs`。在 Headless 用本地模拟模型检查实际请求中的首次出现位置、工具结果及最终输出，不把上下文保留的旧提醒计成二次注入。

### 4. 两端对照和发布前验收

| 用例 | 通过条件 |
|---|---|
| 普通问答、两项快速完成、仅本次、禁止记忆 | 无新增保存提醒和插件发起的工具调用 |
| 纠正后连续执行、首次目录与信号冲突 | 每个输入最多一次，目录及信号不叠加 |
| 阶段完成与收尾 | 检验已执行 7/8 次、提醒距离 9/10 次、维护后第 5/6 次。阶段与兜底合计最多一次，收尾最多一次 |
| 重复快照、重排、撤销再完成、错误、乱序、并行、旧状态 | 不误触发或恢复旧候选，不丢失其他会话字段。ID 不变但同时改名和完成时只建立基线 |
| 直接全完成后继续执行 12 步 | 全完成清单无停滞兜底。已发收尾提醒后即使重建清单也无本轮自主提醒 |
| 无清单、无下一次调用、取消、异常和超时 | 原兜底按规格工作，绝不续跑或把提醒延至下轮 |
| 人工设置可复用经验、重复主题、无价值任务 | 对照调用、成功落盘、下一会话实际采纳。重复主题无多余副本，普通进度无新增记忆 |
| 实际长任务与 /goal | 与基线核对原目标、清单完成、测试结果、交付次数及退出行为。无额外复盘答复、权限变化、提前结束或循环 |

- 在 AGY CLI、Desktop 和 DSH Standard、PTC、Minimal、Cordis 分列实测。再测 DSH Headless 最终文本。真实任务不给模型“请保存”暗示，显式纠正单独测试。无工具可用或无真实凭据时如实标未验证。
- 用相同设备与固定事件比较原版和候选版，分别测普通路径和清单更新路径。复用 [measure-hook.ps1](../../scripts/measure-hook.ps1) 的计时方式，至少各 30 次，记录进程数、p50、p95 和整轮差值。分开报告主动维护带来的额外模型与工具开销。发现任务干扰、持续明显变慢或没有改善时，先撤下该端新增路径再复验。
- 行为落地后同步中英文 README、CHANGELOG 和脱敏验收结果。运行 `git diff --check`、`cargo fmt --check`、`cargo clippy --locked --all-targets -- -D warnings`、`cargo test --locked`、`cargo build --locked`、`node --test tests/dsh/*.test.mjs`、`cargo build --release --locked`、`pwsh -File scripts/check-package.ps1`、`pwsh -File scripts/check-dsh-package.ps1`。

## Review Focus

检查新增观察器是否只消费清单事件，失败是否只影响提醒，状态是否有界，是否引入无关磁盘访问。回退时移除对应事件观察与候选选择，恢复原有提醒逻辑，保留用户记忆和其他工作区改动。验证不包含安装到个人环境、提交、推送或发布。
