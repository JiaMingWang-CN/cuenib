# Cuenib 变更记录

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
