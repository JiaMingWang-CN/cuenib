# Cuenib 接入 DeepSeek Harness 验证记录（Windows x64）

- **日期**：2026-12-25
- **范围**：Windows x64，DeepSeek Harness（DSH）`0.4.0-alpha.1` 原生 Cordis Host bundle（`@local/cuenib`）
- **设计基线**：[DSH 设计规格](../specs/2026-12-25-cuenib-dsh-design.md) · [DSH 实施计划](../plans/2026-12-25-cuenib-dsh.md)
- **验证范围**：实机观察来自发布前构建。Desktop 由用户在本机操作，按用户指定的两次会话核对结果。CLI 使用隔离主目录和模拟模型响应。下列校验和对应 v0.2.0 发布包。

## 1. 环境与工具链版本

| 组件 | 版本 |
| --- | --- |
| Rust / Cargo | `rustc 1.100.1 (2026-11-25)` / `cargo 1.100.1 (2026-11-05)` |
| Node.js | `v26.13.0` |
| PowerShell | `7.6.11` |
| 本机 DeepSeek Harness | `0.4.0-alpha.1`（静态核对 `app.asar` 中 `dsh-tools`、`dsh-working-directory`、`dsh-agent-instructions`、`dsh-agent`、`dsh-session` 源码与 `dsh-doc` 指引） |

## 2. 产物与校验和

| 归档 | SHA-256 | 隔离烟测 |
| --- | --- | --- |
| `dist/cuenib-windows-x64.zip`（AGY 插件包，排除 `dsh` 子树） | `40c9beb4136d6dc1213b77436f8036336dfd6c96cb2f74a21970c1d7f8d03c4c` | 通过（中文/空格路径双入口烟测 + `agy plugin validate --strict`） |
| `dist/cuenib-dsh-windows-x64.zip`（DSH Host bundle，排除 AGY `hooks.json`/`mcp_config.json`/`plugin.json`） | `6e044e80bbaa81d8fc428c5ff9d5b79c5ccf303a376eb4524ce61fd6af67c084` | 通过（中文/空格路径解压、严格 Cordis Proxy、清单校验、五工具写读与首轮目录投递烟测） |

## 2.1 本机实测发现并修复的阻断缺陷

- **缺陷**：首次通过真实 DSH `0.4.0-alpha.1` CLI 启动插件时，`plugin/dsh/index.mjs` 访问了未在 `inject` 中声明的 `ctx.cuenibExchange`，触发 Cordis `ReflectService` 报错：`Error: cannot get property "cuenibExchange" without inject`，导致真实宿主激活失败、五工具 `0/5`。原 `tests/dsh/fixture.mjs` 直接在替身 `ctx` 上挂载了该属性，未能暴露该问题。
- **修复**：
  1. 在 `plugin/dsh/index.mjs` 导出 `name = 'cuenib'` 并移除所有 `ctx.cuenibExchange` 访问，仅通过模块导入调用 `./bridge.mjs` 的 `exchange`。
  2. 在 `plugin/dsh/bridge.mjs` 提供仅用于隔离测试的 `setTestOptions(opts)`，不在 `ctx` 上挂载任何自定义属性。
  3. 在 `tests/dsh/fixture.mjs` 与 `scripts/check-dsh-package.ps1` 中强制使用严格 Cordis `inject` Proxy（访问未声明属性即抛 `cannot get property "<name>" without inject`），并在 `tests/dsh/tools.test.mjs` 新增回归断言。
- **真实宿主隔离复验**：
  - 使用本机 `app.asar` 中的真实 `@deepseek-ai/cordis` 加载解压后的 `@local/cuenib`：`CORDIS_FIBER_STATE: 2 (ACTIVE)`、`LOGGER_ERRORS: 0`、五工具 `5/5` 全部注册并携带共享 `guidance`，真实 `tools/pre-execute` → `execute` → `agent/pre-step` → `fiber.dispose()` 通过。
  - 使用本机 DSH `0.4.0-alpha.1` CLI 在隔离临时 profile 执行 `dsh plugin --profile cuenib-iso add <dir>` 与 `dsh --profile cuenib-iso --dump-config`：全部退出 0，合并树正确包含 `@local/cuenib`。

## 3. 自动化与隔离验证结果

- **Rust 单元与多进程集成测试**：
  - `tests/host.rs`：保留 AGY `UNTRUSTED` 未绑定拒绝、`PreToolUse` 一次绑定与重放拒绝回归。
  - `tests/roundtrip.rs`：核对 5 工具 `tools/list` 契约、`operations::schemas()` 不含 `_cuenibBinding`。
  - `tests/dsh.rs`（4 项）：独立 `~/.dsh/cuenib/`（忽略 `DSH_HOME`）、`schemas` 不建库、硬链接拒绝读取、未知非空/v1/损坏标记/祖先联接指向 AGY 触发 `ROOT_CONFLICT`、两进程争抢单票据 `(1, 1)`、逐字段篡改/过期/重放/AGY 凭据拒绝、无根仅全局与项目读 `SCOPE_DENIED`、等价路径同组、子目录/工作树/移动路径隔离、长路径元数据篡改拒绝、`confirm` 失配/重放拒绝。
  - `tests/index.rs`、`tests/read.rs`、`tests/write.rs`、`tests/trash.rs`、`tests/storage.rs`：全部回归通过（`tests/index.rs` 含精确 `16383`/`16384`/`16385` 与 `13107`/`13108` 字节边界）。
- **Node 适配层与包验收测试**（`node --test tests/dsh/*.test.mjs`，11/11 通过）：
  - `tests/dsh/tools.test.mjs`（4 项）：按需读取不漏正文、部署默认目录不作项目根、拒绝/取消/审批不可用/缺 Agent/远程/A→B→A 审批期切换/重复 token/嵌套调用不落盘、同 `callId` 不同 `token` 并发不串用、AGY `dist/plugin` 排除 `dsh` 子树、严格 Cordis Proxy 拦截未注入属性。
  - `tests/dsh/write.test.mjs`（3 项）：创建 `id != note.name` 拒绝、同名不覆盖、跨会话与子会话不可借用已读证明、先读再改名旧 ID 失效、手改旧基线冲突、敏感内容拦截、双回收批次独立恢复与占用 `EXISTS`、通配永久删除拒绝、合并冲突保留双方、真实子进程落盘后截断 stdout 由 `bridge.mjs` 报告 `OUTCOME_UNKNOWN` 且仅执行一次、同基线并发更新仅一方成功。
  - `tests/dsh/delivery.test.mjs`（2 项）：拒绝/空首步/取消不确认、首轮目录保留先前消息与字面量 `{{cwd}}`、提交确认不覆盖并发 `last_read`、无变化不重发、`guidance.text` 无 AGY 专属字段/路径、压缩丢表面与重启恢复新会话重发、新建→改名→手改（`summaryStale` 与按会话隔离 `needsRead`）→遗忘→恢复→切区闭环、损坏文件诊断不泄正文、无工具 Agent 与远程主机不投递。
  - `tests/dsh/package.test.mjs`（2 项）：分别删除 `bin/cuenib.exe`、`rules.md`、`cordis.patch.yml`、`index.mjs`、`LICENSE` 并重算校验和后 `-VerifyOnly` 均非零失败；校验 SHA-256、`engines.dsh === "0.4.0-alpha.1"` 与双包互斥文件集合。

## 4. 隔离桥接延迟测量（Release）

在独立临时主目录预置 20 条虚构全局记忆，每类 `n = 20` 次调用 `target/release/cuenib.exe dsh`：

| 指标 | P50 (ms) | P95 (ms) | 典型上下文字节 |
| --- | ---: | ---: | ---: |
| `schemas`（不初始化库） | 13.39 | 23.71 | — |
| `plan` 冷启动（首轮投递） | 21.01 | 88.20 | 2209 UTF-8 B |
| `plan` 无变化（已确认后） | 19.88 | 28.06 | `null`（0 B） |

## 5. 逐入口验收矩阵与未验证项

| 入口 / 能力 | 状态 | 说明 |
| --- | --- | --- |
| Windows x64 DSH 私有协议 v1、独立库隔离、一次性票据 | **已通过（自动化）** | `tests/dsh.rs` 真实子进程与 NTFS 验证 |
| DSH 原生适配层五工具管线与 `agent/pre-step` 目录确认 | **已通过（自动化）** | `tests/dsh/*.test.mjs`（11/11，含严格 Cordis Proxy） |
| 真实 DSH `0.4.0-alpha.1` CLI 安装、配置合并与 `@deepseek-ai/cordis` 激活 | **已通过（隔离环境）** | `dsh plugin add`、`--dump-config`、Fiber `ACTIVE`、5/5 工具注册、零错误 |
| AGY / DSH 双独立归档与负例验包 | **已通过（自动化）** | `scripts/check-package.ps1` 与 `scripts/check-dsh-package.ps1` |
| AGY 回归（`agy plugin validate --strict` 与集成测试） | **已通过（自动化）** | 保留 AGY 一次性绑定，存储格式升级为 v2 |
| Desktop 标准模式 | **通过（真实模型）** | 五工具、先读再改、软删除、按批次恢复、增量目录及新会话摘要可见。优化前首次查询多传两次 `scope`，优化后新会话首次 `memory_list({})` 成功 |
| CLI headless | **通过（模拟模型响应）** | 真实插件管理器安装、激活、五工具、跨项目隔离、卸载保留与重装读回。修复了 Cordis 对未注入属性的访问 |
| Desktop 创造模式 | **未验证** | 需独立复验 |
| DSH `0.4.0-alpha.1` 真实 CLI ↔ Desktop 同一 profile 双向会话 | **未验证** | 需独立 Windows 测试账户，不触碰个人配置 |
| 审批弹窗与实际压缩触发 | **未验证** | CLI 在 `read-only` 下使用 `ask` 或 `never` 均直接完成 `memory_write`，不可据此预设限制记忆写入 |
| 无 `VCRUNTIME140.dll` 精简 Windows 容器启动 | **未验证** | 与 v0.1.0 已知限制相同 |

## 6. 独立 Windows 测试账户实机复验步骤

1. 在独立 Windows 测试账户下载/复制 `dist/cuenib-dsh-windows-x64.zip` 与 `.sha256`，核对校验和并解压到独立本地目录。
2. 通过 DSH 插件管理器添加该本地 bundle 目录，确认行 `cuenib`（`@local/cuenib`）启用且无诊断错误，检查 `engines.dsh` 匹配 `0.4.0-alpha.1`。
3. 在标准模式项目 A 中纠正包管理器（npm → pnpm），核对 `~/.dsh/cuenib/` 落盘且 `~/.gemini/cuenib/` 不存在或无变化。
4. 在创造模式新会话中分别记录：`目录含约定`（不含正文）、`正文读取成功`、`建议为 pnpm`。
5. 在同一 profile 下用 DSH CLI 改写该记忆，回 Desktop 新会话读回；再反向验证。
6. 分别让宿主允许/拒绝写操作，核对磁盘变化；测试另一工作树、无根、软遗忘双批次、指定批次恢复、停用/卸载保留原件与重装可读。
