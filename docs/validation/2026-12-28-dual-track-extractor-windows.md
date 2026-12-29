# Cuenib 双轨记忆提取触发验证记录（Windows x64）

- **日期**：2026-12-28
- **依据**：[设计规格 §7](../specs/2026-12-27-cuenib-decoupled-extractor-design.md#dual-track-spec) · [实施计划 §6](../plans/2026-12-27-cuenib-decoupled-extractor.md#dual-track-plan)
- **环境**：Windows NT `10.0.26300.0`，`13th Gen Intel(R) Core(TM) i7-13700H`，`rustc 1.100.1 (2026-11-25)`，`cargo 1.100.1 (2026-11-05)`，Node.js `v26.13.0`，PowerShell `7.6.11`，本机 CLI 版本 `agy 1.6.4`、`dsh 0.4.0-rc.1`
- **隔离边界**：所有测试与基准均在独占临时 `USERPROFILE` / `HOME` / `DSH_HOME` 中运行，仅使用合成对话与本地 loopback 服务。未修改本机安装或 `~/.cuenib/config.json`，未调用真实外部模型，未覆盖 `dist/review-2026-12-28/`。

## 1. 宿主匿名计数语义核实表

| 宿主 / 版本 | 轮次身份与可见时机 | 决策去重与完成证据 | 内容截止位置 | 分级能力 / 实测状态 |
| --- | --- | --- | --- | --- |
| AGY Desktop / CLI `1.6.4` | 首个 `PreInvocation` 绑定 `USER_INPUT` 与 `transcriptPath`；后续 `PreInvocation(inv > 0)` 增量扫描；正常 `Stop(NO_TOOL_CALL)` 收尾 | `source="MODEL" && type="PLANNER_RESPONSE"`，排除非 `DONE` `status`、非空 `error`、`retry`/`is_retry`、`partial`/`streaming`；优先显式决策 ID，其次 `step_index` 去重；两者皆缺降级 Tier 3 | 文件实例 + 字节偏移 `[start_offset, end_offset)` + 首尾 `step_index`；续片附原 `USER_INPUT` 偏移与哈希校验 | **隔离自动化通过完整双轨（Tier 1）**；轮内未刷新时自动降级 Tier 2。**实机交互会话未运行** |
| DSH `0.4.0-rc.1` | `agent/pre-step(step=1)` 绑定真实 `user/message`（`source.kind === 'user'`）；`agent/pre-step(step > 1)` 与 serial `agent/turn-stopping` 均可观察事件（已静态核实本机安装包的 `dsh-agent-loop` / `dsh-session-data` / `dsh-goal-round-driver`） | 同 `(turn, step)` 的非中断 `assistant/message` 去重为 1 次决策；排除 `assistant/attempt`、`llm/retry*`、`interrupted: true`、`tool/call`、`tool/ptc-dispatch*`、`tool/result`；**同时存在有效 `assistant/message` 与对应 `step/end`** 才算轮内完成 | `snapshotEvents(fromSeq)` 增量切片；遇 `compaction/*` 或锚点丢失立即废弃本轮 | **隔离自动化通过完整双轨（Tier 1）**，旧扁平夹具无 `step/end` 降级 Tier 3。**实机交互会话未运行** |
| DSH `0.4.0-alpha.1` / `alpha.2` / `alpha.3` | 本轮未静态核实或实机重跑 | 按上述 Tier 1 / Tier 2 / Tier 3 分级降级规则处理 | 同上 | **未验证**（不能以 `rc.1` 推断 `alpha`） |

## 2. 步骤 A：首版失败复现证据

在修改实现前执行新增复现用例（`node --test tests/dsh/extractor.test.mjs` 与 `cargo test --locked --test extractor_agy repro_a`），均按预期复现首版缺陷：

- **DSH `repro A1`**（1 轮、8 步、7 次 `run_code`、29 次内部 PTC 工具调用，无纠正词与清单完成，正常 `turn-stopping`）：断言轮末派发 `1` 次，首版实测 `0` 次（FAIL）。
- **DSH `repro A2`**（单轮 20 个已核实完成步骤后进入 `agent/pre-step(step: 21)`，未发送 `turn-stopping`）：断言中途派发 `1` 次，首版实测 `0` 次（FAIL）。
- **AGY `repro_a3`**（1 轮、8 次 `PLANNER_RESPONSE` 夹杂 `GENERIC`，正常 `Stop(NO_TOOL_CALL)`）：断言轮末派发 `1` 次，首版实测 `0` 次（FAIL）。
- **AGY `repro_a4`**（单轮 20 次 `PLANNER_RESPONSE` 后触发第 21 次 `PreInvocation`，未发送 `Stop`）：断言中途派发 `1` 次，首版实测 `0` 次（FAIL）。

## 3. 修复后区间切分与回归结果

- **DSH 双轨矩阵（`tests/dsh/extractor.test.mjs`）**：
  - 4 / 5 / 8 / 19 步（均无中途派发）：轮末分别为 `0` / `1` / `1` / `1` 批；8 步 7 次 `run_code` 29 次 PTC 内部调用仅轮末 `1` 批。
  - 20 步结束：`1` 批；重复 `turn-stopping` 不重发。
  - 21 / 40 / 41 步分别切分为 `0..20, 20..21`、`0..20, 20..40`、`0..20, 20..40, 40..41`。
  - 93 步切分为 `0..20, 20..40, 40..60, 60..80, 80..93` 共 5 批；原 `userText` 仅在首批出现，第 2–5 批 `isContinuation: true` 且 `userText: ""`，原用户输入通过 `originUserText` 放入只读 `BACKGROUND_CONTEXT`。
  - 起始步号偏移 + 拆条记录 + 重试 + PTC 调用仍正确去重；编号跳至 20+ 但仅 4 次已核实 `step/end` 时零派发；Tier 3（无 `step/end`）单轮 21 条不触发步骤轨、5 个短轮按 `intervalTurns` 正常派发；`intervalTurns = 3` 仅影响对话轨。
  - 4 短轮 + 21 步长轮 + 后续 1 短轮：首批含 4 短轮 + 长轮首片（共 5 项），末批只补 `20..21`，后续 1 短轮不触发；20 步后取消停止后续尾段；`compaction/*` 断锚丢弃；项目 A → B 重置区段无旧材料。
- **AGY 双轨矩阵（`tests/extractor_agy.rs`）**：
  - `repro_a3`（8 步轮末 `1` 批）、`repro_a4`（20 步中途 `1` 批）全部通过。
  - `agy_dual_track_matrix_41_steps_splits_1_20_21_40_41_and_skips_retries`：插入 `status=FAILED` 与重复 `decision_id` 行后仍精确拆为 3 批（1–20、21–40、41），续片新增区不含 `USER:` 且不泄漏下一区间步骤。
  - `agy_dual_track_4_steps_does_not_dispatch_and_unreliable_step_degrades`：4 步零派发。
- **真实子进程续片隔离与兼容（`tests/extractor_e2e.rs`）**：
  - `dual_track_continuation_compat_origin_user_background_and_anchors`：旧版 v1 `AgySessionExtractorState` 安全反序列化（`schemaVersion: 0`）；拒绝带重复 `userText` 或非法步区间的 DSH 续片；原用户输入滑出 2 条背景窗后仍进入只读 `BACKGROUND_CONTEXT`；原输入禁存与空续片返回 `None`；AGY 续片校验原 `USER_INPUT` 并拒绝内嵌 `USER_INPUT`。
  - `dual_track_real_process_continuation_delta_and_background_isolation`：两次真实 `cuenib extract --host dsh` 子进程请求严格隔离 `BACKGROUND_CONTEXT` 与 `NEW_CONVERSATION_DELTA`，不重发已确认增量。

## 4. 全量质量门禁与双包验收

| 门禁命令 | 退出码 | 结果摘要 |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | 格式一致 |
| `cargo check --locked --all-targets` | 0 | 通过 |
| `cargo clippy --locked --all-targets -- -D warnings` | 0 | 零警告通过 |
| `cargo build --locked` | 0 | Debug 构建通过 |
| `cargo build --release --locked` | 0 | Release 构建通过（`8,023,552` bytes） |
| `cargo test --locked` | 0 | 当次 **97 项** Rust 测试通过（lib 6、dsh 13、extractor_agy 8、extractor_client 6、extractor_e2e 13、host 11、index 13、read 7、roundtrip 3、storage 4、trash 2、write 11，doc-tests 0；注：`extractor_e2e` 新增预算溢出测试修正了测试内进度读取目录，单独重跑通过） |
| `node --test tests/dsh/*.test.mjs` | 0 | 全量 **31/31** 通过 |
| `pwsh -File scripts/check-package.ps1` | 0 | 隔离双入口烟测、空根 `extractor check`、`agy plugin validate --strict`、PE 无 OpenSSL 检查均通过；归档 `dist/cuenib-windows-x64.zip`（SHA-256：`9a809ad68d7fb589af329e70cabd4599aa5be62a0289aca448bef803c44836d9`） |
| `pwsh -File scripts/check-dsh-package.ps1` | 0 | 解压包烟测通过；归档 `dist/cuenib-dsh-windows-x64.zip`（SHA-256：`fdef83de56de3cad70b7739bc6d9ed5f284e9d648265efac9c543537ff428a9c`） |
| `pwsh -File scripts/measure-hook.ps1 -Iterations 30` | 0 | 30 次基准通过（见下表） |

## 5. Hook 时延基准（Release，`n=30`）

| 类别 | P50 (ms) | P95 (ms) | 平均输出 (UTF-8 B) |
| --- | ---: | ---: | ---: |
| `cold-start (inv=0)` | 13.38 | 14.79 | 1665.0 |
| `unchanged (inv=0)` | 11.94 | 13.04 | 2.0 |
| `unchanged (inv=1)` | 11.14 | 11.80 | 2.0 |
| `incremental (inv=0)` | 16.42 | 18.09 | 1679.7 |
| `stop-disabled` | 5.93 | 6.61 | 2.0 |
| `stop-enabled-noop` | 8.17 | 9.05 | 2.0 |
| `stop-long-history-1mb` | 8.27 | 9.36 | 2.0 |
| `pre-mid-step (inv=5)` | 19.11 | 23.27 | 2.0 |
| `pre-checkpoint (inv=20)` | 19.60 | 21.99 | 2.0 |

`stop-long-history-1mb`（约 1 MiB 历史）与短历史 `stop-enabled-noop` 耗时一致（8.27 ms vs 8.17 ms），未发生全量历史扫描；`pre-mid-step (inv=5)` 与 `pre-checkpoint (inv=20)` 耗时持平，证明检查点异步派发不阻塞宿主主循环。

DSH 隔离夹具回调耗时基准（`n=30`，含目录计划检查的完整 `agent/pre-step`，修复 O(delta) 增量切片后）：

| 类别 | P50 (ms) | P95 (ms) |
| --- | ---: | ---: |
| `pre-step (step=6)` | 23.73 | 27.97 |
| `pre-step checkpoint (step=21)` | 24.56 | 28.75 |
| `turn-stopping` | 1.89 | 2.09 |

## 6. 首轮未实测范围

- **AGY Desktop / CLI 实机长任务会话中途提取**：本轮未在真实宿主中运行交互会话，仅通过 `agy plugin validate --strict` 与隔离合成子进程测试，故不宣称实机中途提取已在线验证。
- **DSH `0.4.0-rc.1` 实机长任务会话中途提取与 `alpha.1/2/3`**：仅基于本机 `rc.1` 安装包静态核实事件契约与隔离夹具测试，未运行实机模型会话。
- **真实外部模型（DeepSeek / OpenAI Chat / OpenAI Responses）**：未经当次授权未发起任何外网请求。

## 7. 审核修复复验

存储复现先执行 `cargo test --locked --test trash`。损坏 JSON 被覆盖且活动条目已移动，两个用例分别确认恢复与永久清除均遗留回收站记录。修复后，损坏或无法读取的元数据原样保留，活动条目不移动。正常恢复及清除只删除对应记录。恢复完成后遇元数据解析故障，正文保持已提交状态并返回 `META_NOT_SYNCED`。

DSH 修复前新增夹具复现三项失败。缺失 `turn-stopping` 时取消、错误和无终止事件的轮次均被再次发送。末步完成记录迟到时，5 步和 6 步用例无法取得完整增量。20 步检查点后立即正常结束，在进度未确认时再次启动相同截止。修复后两种 `turn/end` 与末步 `step/end` 到达顺序均通过，取消与无完成证明不会补发，相同截止只启动一次，后续有效轮次仍能补提。AGY 合成子进程覆盖大于 16 MiB 的单条 `GENERIC`、旧越界定位符、随后有效轮次，以及 20 步检查点进度未确认时正常结束且无重复工作进程。两端均正向验证了清单全部完成仍触发后台提取。

并行构建期间，AGY 93 步夹具曾在第 3 批前超过本地模拟服务器的 6 秒寿命，日志记录了连接失败。仅将该夹具的监听寿命调整为 20 秒，并让每次进度等待在超时时指出未确认的序号。

Rust 和 JavaScript 读取同一组中英文信号测试向量。局部限制“修复这个 bug，不要修改公共 API”仍抑制整轮。这个保守取舍减少外发范围，也可能少保存与该限制无关的可复用经验。（2026-12-28 后续已按第 8 节精简：此类局部限制不再本地抑制，仍会脱敏后交给后台模型判断。）

从最终 DSH Release 验收包解压插件，在本机 DSH `0.4.0-rc.1` 的新建独立临时 profile 中运行合成对话，模型请求全部发送至 loopback。匹配 `assistant/message.content[].id` 与 `tool/call.data.callId` 后观察到以下批次。

| 合成轮次 | 实际请求 |
| --- | --- |
| 4 步 | 0 批 |
| 5 步 | 轮末 1 批，4 个工具名 |
| 8 步 | 轮末 1 批，7 个工具名 |
| 21 步 | 首批在第 21 步模型响应返回前收到，有 20 个输出和 20 个工具名。第二批仅包含第 21 步 |

| 最终门禁 | 结果 |
| --- | --- |
| Rust 格式、Clippy `-D warnings`、Debug / Release | 通过，Release 为 7,996,416 字节 |
| `cargo test --locked` | 103 项通过 |
| `node --test tests/dsh/*.test.mjs` | 35 项通过 |
| `scripts/check-package.ps1` | 双入口和空根检查通过，`agy plugin validate --strict` 通过。PE 列出 15 条 DLL 导入，无 OpenSSL。临时 PATH 缺少 Python 与 Python 返回非零均使 `-SkipCopy` 验证失败 |
| `scripts/check-dsh-package.ps1` | 解压包烟测通过 |

候选包只写到 `target/audit-final-4dfee807475d4a01bf6e420ff13e8ca5/`。AGY SHA-256 为 `b36dc3f29ddca3161553843b31d1958b8ca0e15660f02ce90453866111ac6af8`，DSH SHA-256 为 `d418f4479246fcfe87b230ad7ce7a03804541d38f40c926747ed4077672b20a3`。

审核修复候选的 `scripts/measure-hook.ps1 -Iterations 30` 通过。普通中间步 P50/P95 为 34.52/39.54 ms，20 步检查点为 34.66/41.61 ms。启用后无派发的 `Stop` P50/P95 为 17.12/93.80 ms，约 1 MiB 历史用例为 16.91/18.54 ms。与首轮未做同负载配对测量。

AGY 实机交互长任务、DSH 三个 alpha 版本的本轮双轨，以及真实外部模型仍未实测。

## 8. 禁存规则精简复验（2026-12-28）

按用户确认的方案，本地只保留明确的记忆拒绝（如“不要记住”“不要保存这段对话”“别记这件事”）与明确禁止外发、发送给外部模型或第三方的要求，不再用只读、仅本次、一次性、临时、“不要修改公共 API”“不要记录日志”“不要保存文件”等任务限制整轮抑制。实现位于 `src/session.rs` 与 `plugin/dsh/delivery.mjs`；后台提示词 `src/extractor/pipeline.rs` 要求区分临时限制与长期偏好、不保存临时限制本身、只提取独立有用的长期事实与已验证经验、不确定时跳过。敏感脱敏、显式维护过滤、取消/错误/子代理排除不变。

### 8.1 复现与回归

- 扩展 `tests/extractor-signals.json` 后先运行聚焦测试，旧规则在“请只读检查，默认用 pnpm。”上失败（误命中抑制）；同时 `dsh_two_phase_create_and_update_with_suppression_and_no_main_session_mutation` 的 `PRIVATE_MARKER` 断言失败（“不要发给外部模型”轮次被带入本地模拟服务的请求）。修复后同一组聚焦测试全部通过，Rust 与 Node 共用向量逐条一致。
- 复核时收紧英文隐私动词，仅识别发送/分享/上传/转发/泄露/暴露等外传行为，避免把“Do not use external libraries in this project.”、“Do not call external APIs from this module.”和“不要使用外部库，也不要调用外部 API。”这类实现限制误判为禁存；同时补充“不要泄露给第三方”“Do not leak this to third parties.”等明确外泄向量的正例。
- 新增 `tests/dsh/extractor.test.mjs` 的 `explicit privacy requests block every checkpoint while task constraints allow extraction`：21 步中途检查点、轮末和纠错词（“以后默认用 pnpm，别记这件事”“禁止外发，长期约定为 PRIVATE_MARKER”）零派发；随后“仅本次只读检查，不要修改公共 API。以后默认使用 Clippy。”正常派发且只含该有效轮。
- 新增 `tests/extractor_agy.rs` 的 `agy_privacy_requests_override_checkpoints_while_task_constraints_extract`：20 步中途检查点与 Stop 零请求、明确禁外发轮次零请求；带只读/一次性/不要修改公共 API/不记录日志/不保存文件限制的纠正轮正常派发，实际请求含 `TASK_CONSTRAINT_MARKER` 与 `TASK_CONSTRAINT_ANSWER`，不含两轮隐私标记和助手文本。
- `tests/extractor_e2e.rs` 快照载荷回归确认“只读、仅本次”用户文本仍外发且 PEM 被脱敏，而“不要发给外部模型 PRIVATE_MARKER”轮次及其助手文本不出现在任何请求中；`tests/index.rs` 同步更新了旧提醒相关的中性输入。

### 8.2 全量门禁与隔离验包

| 门禁命令 | 退出码 | 结果摘要 |
| --- | ---: | --- |
| `cargo fmt --all -- --check` | 0 | 格式一致 |
| `cargo check --locked --all-targets` | 0 | 通过 |
| `cargo clippy --locked --all-targets -- -D warnings` | 0 | 零警告通过 |
| `cargo build --locked` | 0 | Debug 构建通过 |
| `cargo build --release --locked` | 0 | Release 构建通过（`7,996,416` bytes） |
| `cargo test --locked` | 0 | **104 项** Rust 测试通过（lib 8、dsh 13、extractor_agy 11、extractor_client 6、extractor_e2e 13、host 11、index 13、read 7、roundtrip 3、storage 4、trash 2、write 11，doc-tests 0） |
| `node --test tests/dsh/*.test.mjs` | 0 | 全量 **36/36** 通过 |
| `pwsh -File scripts/check-package.ps1 -PluginOut target/audit-privacy2-d35fd513f386/agy` | 0 | 隔离双入口烟测、空根 `extractor check`、`agy plugin validate --strict`、PE 无 OpenSSL 检查均通过；归档 `target/audit-privacy2-d35fd513f386/cuenib-windows-x64.zip`（SHA-256：`7c90ec0abb0ddf644b390c43144ca23546c584af2dd498550e0d65177658bb05`） |
| `pwsh -File scripts/check-dsh-package.ps1 -OutDir target/audit-privacy2-d35fd513f386/dsh` | 0 | 解压包烟测通过；归档 `target/audit-privacy2-d35fd513f386/dsh/cuenib-dsh-windows-x64.zip`（SHA-256：`f1bcf5464c6ae3c6f7ad5ab65f9788438ad1a4d315580b49ac7fae09de47a961`） |
| `pwsh -File scripts/measure-hook.ps1 -Iterations 30` | 0 | 30 次基准通过（Release，见下） |

本次基准（`n=30`）：`stop-enabled-noop` P50/P95 为 `15.58/16.80` ms，约 1 MiB 历史 `stop-long-history-1mb` 为 `15.34/17.07` ms，`pre-mid-step (inv=5)` 为 `33.82/38.80` ms，`pre-checkpoint (inv=20)` 为 `35.49/40.34` ms。

所有测试和验包仅使用隔离临时目录与本地 loopback 服务，未调用真实外部模型，未修改本机安装或本机配置。AGY/DSH 实机交互长任务与三个 DSH alpha 版本仍未复验。

## 9. 本机安装（2026-12-28）

按用户当次授权，将第 8 节的两个验包安装到本机 AGY `1.6.4` 与 DSH `0.4.0-rc.1` 的 `desktop` profile。安装前已备份到 `%LOCALAPPDATA%\Cuenib\backups\pre-privacy2-20261228-135006`（旧 AGY 插件、旧 DSH bundle、DSH profile 的 `package.json` / `pnpm-lock.yaml` / `cordis.patch.yml`）。

- **AGY**：以最新版包替换 `%USERPROFILE%\.gemini\config\plugins\cuenib`（旧目录整体移入备份）。`agy plugin validate <installed> --strict` 退出 0，`agy plugin list --json` 显示 `cuenib` 已启用（版本号仍为 `0.3.3`，本次为未发布修复）。安装后的 `bin\cuenib.exe` SHA-256 为 `a580b5f84285a6182e5bf6f5e105a97abeda3383da191526f91fd3b97eedc461`，与 Release 产物及最新验收包一致。安装时 AGY 未运行，下次启动加载新版。
- **DSH**：通过 `plugin_manager` 对 `@local/cuenib` 执行移除后重装，最终 profile 依赖为 `link:%LOCALAPPDATA%/Cuenib/bundles/dsh-f1bcf546`（持久 bundle 目录，不使用 `target/` 暂存目录）。安装结果为 `application: applied`；`list_bundles` 显示已启用、已安装，`list_plugins` 的 `include:cuenib` 为 `enabled: true`、`fiberPhase: active`，当前会话记忆工具可调用。安装后的 `delivery.mjs`、`extractor.mjs`、`index.mjs`、`bridge.mjs` 与 `bin\cuenib.exe` 的 SHA-256 均与验包一致。
- 安装后的临时解压目录已清理；`~/.cuenib/` 知识库和本机配置未改动，未执行提交、标签或发布。
