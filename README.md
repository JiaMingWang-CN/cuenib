<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[English](README.en.md)

Cuenib 是面向 Windows x64 的本地长期记忆插件，支持 Antigravity（AGY）Desktop / CLI 和 DeepSeek Harness（DSH）。v0.4.0 的 DSH 插件支持 `0.4.0-alpha.1`、`0.4.0-alpha.2`、`0.4.0-alpha.3` 和 `0.4.0-rc.1`，无需设置版本豁免。

[0.4.0-rc.1 兼容性验证](docs/validation/2026-12-27-dsh-rc1.md)与 [alpha.2 兼容性验证](docs/validation/2026-12-26-dsh-alpha2.md)均使用真实 Headless 宿主和本地模拟模型（未重跑 `alpha.1`/`alpha.2` 或单独实测 `alpha.3`）。Desktop 四种模式的真实模型结果来自 [alpha.1 历史实测](docs/validation/2026-12-25-dsh-windows.md)，尚未在 `alpha.2` / `rc.1` 重测。Desktop 与 CLI 双向互通仍未验证。另见 [AGY 实机验收](docs/acceptance.md)。

> **升级与手工过渡提示（无自动迁移）**：v0.3.3 起将 AGY 与 DSH 的知识根目录统一为 `~/.cuenib/`（v2 格式），运行态按宿主隔离在 `~/.cuenib/runtime/agy/` 与 `~/.cuenib/runtime/dsh/`。运行时**不会**探测、迁移、回退或清理旧 `~/.gemini/cuenib/` 或 `~/.dsh/cuenib/`。升级前请按下方“手工升级与合并”操作。

> **从 v0.1.0 升级前请备份整个 AGY 记忆库。** v0.2.0 起使用 v2 格式。遇到 v1 库会返回 `ROOT_CONFLICT`，保留原件，不自动迁移。

目标是让 Agent 在新会话中延续个人偏好、项目约定和经过验证的经验，减少重复纠正。每条记忆由名称、摘要和 Markdown 正文组成。先看目录（16 KiB 有界分页），需要时再按需读取正文。

[v0.3.1 发布前实测](docs/validation/2026-12-26-task-memory-windows.md)覆盖两端各四轮会话。AGY 在新会话采用了纠正后的标题。DSH 首轮漏存标题，补充约定后，新会话同时采用了虚拟环境、标题和未验证项三项要求。本轮未覆盖 DSH 全部模式。

## 可选后台记忆提取器

升级后，Cuenib 移除了主循环中的五类主动写入提醒和空目录保存提示：主 Agent 可自主调用 `memory_list` / `memory_read` 读取与应用记忆，但仅在用户明确要求时调用 `memory_write` / `memory_forget` / `memory_restore`。**未配置、禁用、配置错误或服务不可用时没有自动保存兜底**，仍可正常读取和显式维护记忆。

先启动宿主完成一次初始化，或运行 `cuenib extractor check`（零联网，仅在 `~/.cuenib/` 不存在或为空时按 v2 规则初始化）。随后由用户自行创建 `~/.cuenib/config.json`（请勿将密钥写入仓库或让 Agent 读取该文件，强烈推荐使用 `env:` 引用环境变量）：

```json
{
  "extractor": {
    "enabled": true,
    "allowForget": true,
    "logConversations": false,
    "provider": "deepseek",
    "modelName": "deepseek-chat",
    "apiKey": "env:DEEPSEEK_API_KEY",
    "url": "https://api.deepseek.com",
    "reasoningEffort": "",
    "intervalTurns": 5
  }
}
```

- **默认禁用**：`enabled` 默认为 `false`，仅显式设为 `true` 才会外发并启用本地队列留存。
- **采集与异步攒批**：两端只负责轻量采集并写入统一轮次（用户原话、可见回复、工具调用及结果，经大块噪音折叠与基础脱敏）；Rust 通过按宿主隔离的本地文件队列（`~/.cuenib/runtime/<host>/extractor/queue/`）按会话串行消费。满足任一条件即触发处理：累计满 `intervalTurns` 轮（默认 5，范围 1–64）、清洗后满 6000 字、发生实质改动或失败修复验证、收到可靠结束信号或项目切换，或空闲 5 分钟后刷出尾批并自动退出。处理完成后删除对应原始队列文件。
- AGY 在轮末发现日志未写完时，后台默认等待最多 30 秒。超时仍保留该轮，下次同会话消费者启动时补读。两端遇到空白、截断或格式错误的遗忘代号时暂停消费，保留待处理队列。
- **两步异步整理**：第一步滚动更新当前会话总结（5 个固定字段，仅用于后台衔接，不向主 Agent 注入）；第二步检索当前项目与全局库的相关旧条目，再结合总结和本批证据决定新增、更新、可恢复软作废或跳过。第一步成功而第二步失败时复用检查点；跨会话修改冲突时重读最新内容并重试一次。
- 总结提示词要求只保留下一批需要的结果、已确认的选择、关键排错证据和未决问题。长期记忆只采纳有新证据的内容，区分用户决定与 Agent 建议。模型仍可能误判，重要约定请核对原文。
- **权限边界与显式优先**：`allowForget` 默认为 `true`，后台仅允许可恢复软作废到 `.trash`（禁止永久删除）；设为 `false` 时作废动作跳过并记日志 `forget_unauthorized`，不影响同批其他有效动作。用户明确要求“记住”时由主 Agent 直接调用工具当场确认，后台只跳过已覆盖事实，仍保留同轮其他排错经验。同一宿主同一会话成功执行 `memory_forget` 会轮换遗忘代号并立即清理旧队列与滚动总结。
- **本地隐私拦截**：仅当用户明确要求不要记忆、不要保存到记忆，或明确禁止外发、发送给外部模型或第三方时，整轮才在本地排除不入队。只读、一次性、临时和“不要修改公共 API”等任务限制不阻止外发。基础脱敏无法覆盖所有敏感信息。
- **本机排查**：常规 `extractor.log`（256 KiB 轮转）记录校验原因、会话摘要标识、请求次数和错误类别，不保存正文。`extractor.logConversations` 默认关闭，开启后在 `~/.cuenib/runtime/<host>/extractor/conversations.jsonl` 最多保留 1 MiB 脱敏总结与证据。
- **Shell 边界**：DSH 插件拦截 `read` / `read_file` / `read_image` / `str_replace_editor` 直接读取 `~/.cuenib/config.json`，双端均拦截直写 `~/.cuenib/`，但规则与工具拦截均无法隔绝 Shell 等其他访问。
- **自检命令**：`cuenib extractor check`（默认零联网）和 `cuenib extractor check --ping`（发送一次无用户数据的合成探测请求）。
- **验证状态**：本轮重构已通过隔离自动化测试、双宿主验包与 Hook 基准；两端实机交互会话及真实外部模型仍待实测。历史验证见[首版提取器验证](docs/validation/2026-12-27-decoupled-extractor-windows.md)与[双轨触发验证](docs/validation/2026-12-28-dual-track-extractor-windows.md)。

## 入口、工具与存储

- AGY 通过 `cuenib hook` 处理 `PreInvocation`、`PreToolUse`、`PostToolUse`（`matcher: ".*"` 补齐工具结果，未启用提取器时零锁直接返回 `{}`）和 `Stop` 事件，通过 `cuenib mcp` 启动 MCP 服务。两个入口共用插件自带的 `cuenib.exe`（无需 Node 或 Rust 运行时；目标 Windows 需常见的 `VCRUNTIME140.dll`）。
- 提供的 MCP 工具：`memory_list`、`memory_read`、`memory_write`、`memory_forget`、`memory_restore`。
- AGY 和 DSH 的 `memory_write` 需二选一。新建时设置 `expectAbsent=true` 和 `id=note.name`，省略 `base`。更新时先在当前会话用 `memory_read` 读取原条目，将返回的 `revision` 作为 `base`，省略 `expectAbsent`。
- AGY Desktop、AGY CLI 与 DeepSeek Harness（DSH）共用中立 v2 知识根目录 `~/.cuenib/`（固定取自 `USERPROFILE`，为空时回退 `HOME`，忽略 `DSH_HOME`）：
  - `cuenib.root.json`：v2 根标记（解析时忽略未知扩展字段）
  - `global/`：跨宿主共享的个人通用偏好
  - `projects/<项目标识>/`：按规范化后的完整工作区路径隔离，子目录和不同工作树各自独立
  - 每个作用域包含独立回收站 `.trash/`、共享 `.meta.json` 基线和 `.lock` 读写锁。
  - `runtime/agy/{bindings,sessions,extractor}/` 与 `runtime/dsh/{dsh-tickets,sessions,extractor}/`：各宿主独占的运行态、一次性凭据与提取器状态（进度、遗忘代号、日志），同名 `session_id` 也不共享已读证明、投递状态、提取进度或凭据。
  - **并发与降级**：协作进程按作用域持 Win32 共享读锁 / 排他写锁（单锁最多等待 3 秒，请求共享 8 秒预算，稳态扫描零写缓存、不取排他锁）。写/显式读超时返回 `IO_ERROR` 且不提交；自动投递输出前超时降级为纯文本提示且不覆盖已确认基线，输出后确认超时保留待发状态以便下一轮重投。
  - Cuenib 不会自动迁移或清理任何旧记忆库；遇到未知非空目录、v1 或损坏标记、重解析点/硬链接会返回 `ROOT_CONFLICT` / `SCOPE_DENIED` / `UNSAFE_REPLACE` 并拒绝覆盖。
- **DeepSeek Harness（DSH）原生接入**：
  - 使用独立的原生 Cordis Host bundle（`@local/cuenib`，打包自 `plugin/dsh/`），通过短命私有管道调用随包的 `cuenib.exe dsh`（一次性锁定 `dsh` 宿主身份）。

## 安装（Windows x64）

1. **AGY 插件**：前往 [GitHub Releases](https://github.com/JiaMingWang-CN/cuenib/releases) 下载 `cuenib-windows-x64.zip` 与 `cuenib-windows-x64.zip.sha256` 并核对校验和，解压到 `%USERPROFILE%\.gemini\config\plugins\cuenib\`（升级时若 Desktop 正在运行且占用 `bin\cuenib.exe`，请先重启 Desktop 或重命名旧文件后再覆盖）。可通过 `agy plugin validate "$env:USERPROFILE\.gemini\config\plugins\cuenib" --strict` 验证清单与文件完整性。
2. **DSH Host bundle**：从同一发布页下载 `cuenib-dsh-windows-x64.zip` 及其 `.sha256`，核对校验和后解压到独立目录，通过 DSH 插件管理器添加该本地包，再重启 DSH。

## 本地构建与验包

AGY 验包需要 PATH 中可用的 `python` 来读取 Windows 可执行文件的 PE 导入表。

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

两个验包脚本分别产出互不包含对方资源的 `dist/cuenib-windows-x64.zip` 与 `dist/cuenib-dsh-windows-x64.zip` 及各自 SHA-256 校验文件，并在含中文与空格的临时目录下执行烟测（若安装有 `agy` 则同时执行 `agy plugin validate --strict`）。卸载、停用或更新插件目录时，共享知识库 `~/.cuenib/`（及历史旧库）均保留不变。

## 手工升级与合并（从分库 v0.3.0–v0.3.2 过渡到 `~/.cuenib/`）

1. **前提与备份**：关闭全部新旧宿主及相关进程，完整备份源库（`~/.gemini/cuenib/`、`~/.dsh/cuenib/`）和已有目标库（如有）。确认源库为合法 v2、无异常链接或重解析点；发现 `.tx-*`、未完成暂存目录或归属不明文件时立即停止该库迁移并先在隔离副本核清。全程**排除** `runtime/`、`.lock` 和 `.tmp` 残留文件。
2. **单库复制（仅限空目标）**：
   - *路径 A*：全新空目录时，先复制合法 v2 `cuenib.root.json`，再复制 `global/` 和 `projects/`（保留 `.workspace.json`、有效 `.meta.json`、`.trash/` 及 `.trash-meta.json`）。只复制知识目录而缺 `cuenib.root.json` 会返回 `ROOT_CONFLICT` 并保留原件。
   - *路径 B*：先启动一次新版初始化合法空 `~/.cuenib/` 后完全退出，再复制 `global/` 和 `projects/`，保留目标的 `cuenib.root.json`。
3. **双库合并（在隔离副本上逐域核对，禁止整目录覆盖）**：
   - `global/` 只与 `global/` 合并；`projects/` 必须核对目录键与 `.workspace.json` 指向同一规范化完整路径，归属不一致时停止该项目合并。
   - 活动条目按规范化名称核对，同名异文由人工决定取舍或合并（改名须同步文件名和 Frontmatter `name`）。
   - `.meta.json` 按最终保留条目选取对应来源基线以保留 `summaryStale` 告警；人工合并内容须同步核对摘要并重建该项基线。
   - `.trash/` 按 `trashId` 连同 `.trash-meta.json` 合并；同 `trashId` 内容或元数据冲突时停止并保留双方副本。
4. **启用与回退**：核对活动条目、回收条目和项目归属无误后再启用新版，保留旧库与备份。未升级的旧版插件仍读写旧目录，其后续写入不会同步到 `~/.cuenib/`；需回退时停用新版并保留现场，禁止反向覆盖旧库。

## 记忆维护建议

新会话首次投递有界目录，空目录也会给出明确状态。DSH 支持 `standard`、`ptc`、`minimal`、`cordis` 四种模式（`chat` 遵循宿主白名单）。目录用 `<system-reminder>` 包裹并追加到消息末尾，`ptc` 提供 `await tools.memory_*` 调用方式，`minimal` 清空系统规则时在目录内附上精简核心准则。启用后台提取器后，两端采集已结束轮次并交由后台按批次或关键事件异步整理（详见上文“可选后台记忆提取器”）。

例如，“请记住，以后不要保存明文密码”表达长期约定。只有用户明确要求不要记忆、不要保存本轮内容，或禁止外发、禁止发送给外部模型或第三方时，本地才会把整轮排除在后台提取之外；只读、一次性、临时和“不要修改公共 API”等任务限制不再拦截外发，仍会在基础脱敏后交给后台模型判断其中是否有值得长期保存的事实（临时限制本身不保存）。如需完全阻止某轮内容发给配置的模型，请明确说“不要记住本轮内容”或“不要发给外部模型”。

AGY `PreToolUse` 与 DSH `tools/pre-execute` 拦截文件写入和补丁类工具直接修改 `~/.cuenib/`。DSH 另拦截四种读取工具直接读取 `~/.cuenib/config.json`（见上文 Shell 边界）。冲突和前置条件错误会在可用时附带当前版本或冲突 ID 及下一步操作。

由于知识在多宿主间共享，规则建议优先沉淀宿主无关的经验与约定；确需记录单宿主专属技巧时，请在摘要中标明“仅 AGY：”或“仅 DSH：”。

Agent 应先查重，跳过临时要求、敏感内容及用户禁止保存的信息。项目约定只写入当前项目。目录提示用于查找记忆。要确认某条约定已保存，可在新会话中要求列出记忆并读取对应条目。

**建议优先通过 Agent 创建、修改、重命名和整理记忆**，让它一起核对名称、摘要和正文，避免三者不一致。例如，“请更新包管理器约定，把安装命令和摘要一起改成 pnpm。”

也支持直接编辑 Markdown。手动编辑时请同步检查名称和摘要，保存后再让 Agent 继续修改（Agent 会检测 `summaryStale` 并要求重读合并）。文件名去掉 `.md` 后是该范围内的 ID，改文件名会使原引用失效。直接从文件系统删除会绕过插件回收站。

## 回收站、恢复与权限边界

实测 DSH CLI 0.4.0-alpha.1 在 `read-only` 下，审批策略为 `ask` 或 `never` 时，`memory_write` 均可直接写入。请勿依赖该预设阻止记忆写入。

- 普通遗忘（`memory_forget`，默认 `permanent=false`）会把条目移入当前作用域的 `.trash/`，并生成唯一 `trashId`（支持同一 ID 多个历史版本并存）。通过 `memory_list(trash=true)` 与 `memory_read(trash=true)` 查看，再指定具体 `trashId` 调用 `memory_restore` 恢复。元数据损坏或不可读时，普通遗忘会保留原条目。恢复或永久清除回收条目后会同步移除对应元数据，提交后同步失败时返回 `META_NOT_SYNCED`。
- **权限限制说明**：插件不主动返回 `allow` 或 `force_ask` 绕过宿主权限策略，完全继承当前会话权限。若宿主按工具名粒度统一授权（例如直接允许 `memory_forget`），宿主无法区分 `permanent=false` 与 `permanent=true` 分别弹窗；插件通过规则约束 Agent 仅在用户明确要求永久删除特定对象时才传 `permanent=true`。
- `PreToolUse` → MCP 一次性绑定仅防串会话、重放与 Hook 故障，不宣称防御同一 Windows 账户下的恶意进程。

## 参与与许可

- [贡献指南](CONTRIBUTING.md) · [安全策略](SECURITY.md) · [行为准则](CODE_OF_CONDUCT.md) · [变更记录](CHANGELOG.md)
- 许可：[MIT + NO CLAUDE（MITNC-1.0）](LICENSE)。**源码可见**，不属于 OSI 定义的开源许可。第三方材料遵循各自的许可证。
