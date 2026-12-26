# Cuenib 长任务记忆提醒验证记录（Windows x64）

- **日期**：2026-12-26
- **范围**：Windows x64，AGY `1.6.4` 与 DeepSeek Harness（DSH）`0.4.0-alpha.1`
- **依据**：[设计规格](../specs/2026-12-26-cuenib-task-memory-design.md) · [实施计划](../plans/2026-12-26-cuenib-task-memory.md)
- **隐私边界**：自动化、基准和包校验使用隔离环境。第 6 节为用户在独立测试仓库发起的真实模型验收，仅记录脱敏后的行为与结果。

## 1. 环境

| 组件 | 版本 |
| --- | --- |
| OS | `Microsoft Windows NT 10.0.26300.0` |
| CPU | `13th Gen Intel(R) Core(TM) i7-13700H` |
| Rust / Cargo | `rustc 1.100.1 (2026-11-25)` / `cargo 1.100.1 (2026-11-05)` |
| Node.js | `v26.13.0` |
| AGY CLI | `1.6.4` |
| DSH CLI | `0.4.0-alpha.1` |

## 2. 自动化与严格校验结果

- **AGY**：
  - `plugin/hooks.json` 新增 `PostToolUse`（精确匹配 `^update_steps$`），通过临时暂存目录 `agy plugin validate <staged> --strict`。
  - `tests/index.rs` 新增矩阵测试（真实 `cuenib hook` 子进程）：验证观察回调输出 `{}`、首次目录优先不叠加、两项快速完成不触发、7/8 调用门槛、9/10 提醒距离、维护后第 5/6 次冷却、明确纠正单次触发与负向排除、禁止记忆/只读/仅本次整轮抑制、同 ID 改名并完成重建基线、全完成不触发停滞兜底、撤销再完成不重发、重复 `toolCall.id` 与乱序 `stepIdx` 忽略、子代理忽略、旧 v0.3.0 `SessionState` 兼容并保留 `lastRead` 与 `deliveredDigest`、切区失效。
  - `tests/host.rs`、`tests/write.rs` 既有权限拒绝与读版本保护全部通过。
- **DSH**：
  - `tests/dsh/delivery.test.mjs` 新增矩阵测试：覆盖与 AGY 对称的 7/8、9/10、5/6 边界、纠正与抑制、外层 `run_code` 不猜测内部动作、错误结果与重复 `token` 忽略、同 ID 改名并完成、全完成跳过停滞兜底、子代理忽略、切区与取消清理、以及中段检查零额外桥接进程。

## 3. 时延对照（n=30，Release）

### 3.1 AGY `scripts/measure-hook.ps1`（20 条虚构全局记忆）

| 类别 | 原版 P50 (ms) | 原版 P95 (ms) | 候选版 P50 (ms) | 候选版 P95 (ms) | Avg UTF-8 B |
| --- | ---: | ---: | ---: | ---: | ---: |
| `cold-start (inv=0)` | 12.20 | 16.75 | 13.33 | 14.82 | 2958 |
| `unchanged (inv=0)` | 11.10 | 11.96 | 11.00 | 11.70 | 2 |
| `unchanged (inv=1)` | 10.81 | 12.58 | 10.99 | 12.00 | 2 |
| `incremental (inv=0)` | 19.47 | 21.12 | 20.22 | 23.30 | 2641.7 |
| `PostToolUse(update_steps)` | — | — | 6.73 | 10.99 | 2 |

二进制大小：`5,021,696` bytes → `5,098,496` bytes（`+76,800` bytes）。

### 3.2 AGY 场景回放（临时目录，单轮对照）

| 场景 | 原版进程数 / 注入数 / 总耗时 | 候选版进程数 / 注入数 / 总耗时 |
| --- | ---: | ---: |
| `short-qa` | 2 / 1 / 15.4 ms | 2 / 1 / 21.7 ms |
| `long-no-checklist` | 13 / 2 / 87.5 ms | 13 / 2 / 92.5 ms |
| `checklist-updates` | 10 / 1 / 57.2 ms | 13 / 2 / 94.2 ms |
| `explicit-correction` | 3 / 1 / 18.8 ms | 3 / 2 / 29.2 ms |

### 3.3 DSH 内存内观察与中段检查（n=30）

| 指标 | P50 (ms) | P95 (ms) | 额外桥接进程数 |
| --- | ---: | ---: | ---: |
| `todo_write` `tools/result` | 0.008 | 0.122 | 0 |
| 中段 `agent/pre-step` | 0.006 | 0.028 | 0 |

## 4. 自动化阶段未验证项

以下为当时未覆盖的范围。后续 Desktop 实测见第 6 节。

- AGY Desktop 实机与长时间 `/goal` 真实模型保存率对照。
- DSH `0.4.0-alpha.1` Desktop（`standard`、`ptc`、`minimal`、`cordis`）真实模型响应与事件覆盖。
- DSH Headless 本地 loopback 模拟模型完整会话端到端回放。
- 无 `VCRUNTIME140.dll` 精简 Windows 容器启动。

## 5. 可靠性与经验维护补充验证（2026-12-26）

依据：[补充实施计划](../plans/2026-12-26-cuenib-memory-reliability.md)。

### 5.1 Task 1～4 回归与静态路径盘点

- **Task 1（AGY 会话状态只读保护）**：新增 `try_save_session_state`，5 条可选提醒分支均在落盘成功后才发出。真实子进程回归 `agy_readonly_session_state_stops_optional_reminders_and_cleans_temp_files` 确认：修复前 `inv=8` 连续输出阶段提醒；修复后只读期 `Stage`（8/9/10）、`Wrapup`、`Correction`、`LongLoop` 均返回 `{}` 且无 `.tmp.*` 残留，MCP `memory_write` 仍成功落盘，恢复后新轮正常。
  - **宿主字段限制（暂停该子路径验收）**：AGY 1.6.4 `PostToolUse` 仅含轨迹 `stepIdx`，不含模型调用序号 `invocationNum`，因此在持续不可写期间无法在不混用日志步号与调用序号、不建旁路文件的前提下判定旧阶段候选是否已过期。当前仅保证恢复后至多消费一次、绝不重复循环，不作“持续只读恢复后必然丢弃旧阶段候选”的承诺。
- **Task 2（双端短句级禁止保存判定）**：修复前两端均复现 `"不要把这次的结果写入记忆"` 反向命中纠正提醒。改为同短句“否定词先于记忆动作”判定（排除“不要忘/别忘/don't forget”），两端测试 `agy_clause_scoped_suppression_blocks_negated_saves_without_blocking_corrections` 与 `dsh_clause_scoped_suppression_blocks_negated_saves_without_blocking_corrections` 均通过（负例全抑制、正例 `"记住以后不要用 npm，统一用 pnpm"` 单次触发、`"这次必须通过测试"` 不误触发）。
- **Task 3（DSH 丢失确认、取消与迟到确认）**：修复前会话 A 因旧提醒留在 `inflight` 导致中段多余桥接调用。移除普通提醒对 `inflight` 的依赖、补齐取消/拒绝/换区提前返回前清理 `pendingCandidate`、异步返回后重核轮次与作用域并在目录确认回写前校验作用域与轮次。`dsh_lost_reminder_confirm_abort_reject_and_late_catalog_confirm` 通过，且 `next()` 每次 `agent/pre-step` 恰好调用 1 次。
- **Task 4（AGY 并发完整快照读改写盘点与锁收紧）**：
  - `src/catalog.rs::read_inner`（L580–L590）：DSH 外层持锁，AGY `mcp.rs::dispatch` 原先无锁。
  - `src/store.rs::write_with_post_close_hook`（L202–L212 / L232–L303）：AGY 原先无锁。
  - `src/store.rs::forget`（L350–L456）：AGY 原先无锁。
  - `src/store.rs::restore`（L493–L577）：AGY 原先无锁。
  - `src/host.rs::record_tool_activity` 与 `src/session.rs::{observe_agy_steps, plan_agy_delivery, confirm_delivery}`：均持 `SessionLock`。
  - 修复：在 `src/mcp.rs::dispatch` 调用 `operations::execute` 之前获取 `SessionLock` 并调用 `record_tool_activity_locked`（锁顺序仍为先 `SessionLock` 后 `ScopeLock`，不改动 `operations::execute`）。`concurrent_agy_hook_checklist_and_mcp_read_write_preserve_state`（6 轮 `Barrier` 同步交错）通过：无伪冲突、保留 `deliveredDigest`/`lastRead`/清单指纹/维护冷却、真实旧 `base` 仍返回 `CONFLICT`、无死锁。

### 5.2 Task 5 适用范围与局部修正对照表

| 验收场景 | 自动化不变量 | 真实模型决策（首次操作正确数 / 误用数 / 约定保留数） |
| --- | --- | --- |
| 无记忆与正确记忆 | 目录/规则/工具契约通过 | 未验证（无独立测试账户与在线模型凭据） |
| pnpm 迁移至 Bun，原记忆未改 | 未验证（依赖真实模型核对） | 未验证（无独立测试账户与在线模型凭据） |
| 主工作区与独立子项目使用不同工具 | 工作区路径隔离与摘要无泄露通过 | 未验证（无独立测试账户与在线模型凭据） |
| 用户只将 Vitest 改为 Jest | 局部更新闭环通过（保留 pnpm、Biome 原版本） | 未验证（无独立测试账户与在线模型凭据） |
| 旧规避方法失败后找到原因 | 未验证（依赖真实模型判断） | 未验证（无独立测试账户与在线模型凭据） |
| 仓库已有完整说明、仅本次改变或明确禁止 | 抑制与版本不变通过 | 未验证（无独立测试账户与在线模型凭据） |

第 5 节仅记录自动化结果。AGY CLI 与 DSH Headless 的真实长任务未在本轮验证。Desktop 情况见下节。

### 5.3 30 次 Release 复测对照（补充修复后）

| 指标 | P50 (ms) | P95 (ms) | 备注 |
| --- | ---: | ---: | --- |
| `cold-start (inv=0)` | 12.11 | 13.04 | 2958 Avg UTF-8 B |
| `unchanged (inv=0)` | 10.04 | 10.89 | 2 Avg UTF-8 B |
| `unchanged (inv=1)` | 10.28 | 12.84 | 2 Avg UTF-8 B |
| `incremental (inv=0)` | 17.59 | 19.48 | 2641.7 Avg UTF-8 B |
| `PostToolUse(update_steps)` | 6.68 | 11.92 | 2 Avg UTF-8 B |
| DSH `todo_write` `tools/result` | 0.010 | 0.069 | 0 额外桥接进程 |
| DSH 中段 `agent/pre-step` | 0.008 | 0.041 | 0 额外桥接进程 |

二进制大小：`5,078,016` bytes。

## 6. v0.3.1 发布前的真实模型验收

本机安装候选实现后，用户分别在 AGY Desktop 和 DSH Desktop 的两个独立 pytest 测试仓库完成四轮会话。实测时清单版本仍为 `0.3.0`。正式包改为 `0.3.1` 后另做构建和隔离验包。前五节的性能和体积数据属于对应开发阶段。

起点为同一提交 `aa55975`，两个仓库原有日志测试各 59 项通过，单独复现了清空日志后仍能读到旧记录的问题。第一轮给出测试环境和汇报标题两项要求。第二、四轮均在新会话中只要求复查或运行测试，不重复约定。检查目录、实际工具返回、执行命令与交付内容。

| 轮次 | AGY Desktop | DSH Desktop |
| --- | --- | --- |
| 1 · 修复日志问题 | 空目录启动，查重后并行创建两条项目记忆。五次清单更新触发一次阶段提醒。使用项目 `.venv`，以「云杉验收」汇报，60 项通过 | PTC 首步直接创建 `.venv` 约定，未调用 `memory_list`。当轮用了「云杉验收」，但没有保存标题。未调用 `todo_write`，早期写入静音了长循环兜底。60 项通过 |
| 2 · 新会话复查 | 读回两条正文，使用 `.venv` 和「云杉验收」，两项均采用 | PTC 读回唯一的测试环境约定，使用 `.venv`，未采用首轮标题。两项中采用一项 |
| 3 · 纠正或补充 | 读取原条目并带版本更新，名称、摘要和正文同步改为「青竹复核」。旧名称消失，测试环境条目版本未变 | 直接调用工具时首次将字符串 `"null"` 作为分页游标，收到 `INVALID_INPUT`。改用 `memory_list({})` 后成功。新建一条汇报约定，同时包含「青竹复核」和单列未验证内容。原环境条目未变 |
| 4 · 新会话复验 | 读回两条最新正文，采用两项约定，60 项通过，未再写入 | PTC 首步读回两条正文。第 12 步收到一次兜底提醒。实际使用 `.venv`、以「青竹复核」列出测试结果并单列未验证内容，三项均采用。60 项通过，未再写入 |

两端各四轮均正常结束，未观察到强制续跑或额外复盘答复。AGY 验证了改名后跨会话采用新标题。DSH 第三轮为新建，不能据此认定完成了旧条目更新。DSH 首轮遗漏和第三轮游标错误均保留为观察项。第四轮未调用 `memory_list`，不能用它证明游标问题已消失。

这些样本不能推算长期保存率。DSH 阶段提醒及全部预设、AGY 长时间 `/goal`、单条记忆内多项约定的局部修改、环境变化后放弃旧经验等，仍需单独的真实模型对照。此轮没有修改提醒策略。
