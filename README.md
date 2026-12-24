<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[English](README.en.md)

Cuenib 是面向 Windows 上 Antigravity Desktop 和 CLI 的本地长期记忆插件。当前已完成 `v0.1.0` 本地候选版实现、19 项多进程集成测试、Hook 基准测量及 AGY CLI 1.6.4 `agy plugin validate --strict` 校验；**尚未公开发布，真实 Desktop 与交互式 CLI 跨端实机验收待授权后执行**。详见 [验收记录](docs/acceptance.md)。

目标是让 Agent 在新会话中延续个人偏好、项目约定和经过验证的经验，减少重复纠正。每条记忆由名称、摘要和 Markdown 正文组成。先看目录（16 KiB 有界分页），需要时再按需读取正文。

## 入口、工具与存储

- 宿主通过 `cuenib hook` 处理 `PreInvocation` 和 `PreToolUse` 事件，通过 `cuenib mcp` 启动 MCP 服务。两个入口共用插件自带的 `cuenib.exe`（无需 Node 或 Rust 运行时；目标 Windows 需常见的 `VCRUNTIME140.dll`）。
- 提供的 MCP 工具：`memory_list`、`memory_read`、`memory_write`、`memory_forget`、`memory_restore`。
- Desktop 和 CLI 共用 `~/.gemini/cuenib/`：
  - `global/`：个人通用偏好
  - `projects/<项目标识>/`：按本地 Git 公共目录（或非仓库根路径）隔离的项目记忆
  - 每个作用域包含独立回收站 `.trash/`。
  - Cuenib 不会自动迁移或清理任何旧记忆库；遇到未知非空目录或未知格式版本会返回 `ROOT_CONFLICT` 并拒绝覆盖。

## 本地构建与验包

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
pwsh -File scripts/check-package.ps1
```

验包脚本会产出 `dist/plugin/`、`dist/cuenib-windows-x64.zip` 及其 SHA-256 校验文件，并在含中文与空格的临时目录下执行双入口烟测（若安装有 `agy` 则同时执行 `agy plugin validate --strict`）。卸载或更新插件目录时，用户记忆 `~/.gemini/cuenib/` 保留不变。

## 记忆维护建议

**建议优先通过 Agent 创建、修改、重命名和整理记忆**，让它一起核对名称、摘要和正文，避免三者不一致。例如，“请更新包管理器约定，把安装命令和摘要一起改成 pnpm。”

也支持直接编辑 Markdown。手动编辑时请同步检查名称和摘要，保存后再让 Agent 继续修改（Agent 会检测 `summaryStale` 并要求重读合并）。文件名去掉 `.md` 后是该范围内的 ID，改文件名会使原引用失效。直接从文件系统删除会绕过插件回收站。

## 回收站、恢复与权限边界

- 普通遗忘（`memory_forget`，默认 `permanent=false`）会把条目移入当前作用域的 `.trash/`，并生成唯一 `trashId`（支持同一 ID 多个历史版本并存）。通过 `memory_list(trash=true)` 与 `memory_read(trash=true)` 查看，再指定具体 `trashId` 调用 `memory_restore` 恢复。
- **权限限制说明**：插件不主动返回 `allow` 或 `force_ask` 绕过宿主权限策略，完全继承当前会话权限。若宿主按工具名粒度统一授权（例如直接允许 `memory_forget`），宿主无法区分 `permanent=false` 与 `permanent=true` 分别弹窗；插件通过规则约束 Agent 仅在用户明确要求永久删除特定对象时才传 `permanent=true`。
- `PreToolUse` → MCP 一次性绑定仅防串会话、重放与 Hook 故障，不宣称防御同一 Windows 账户下的恶意进程。

## 参与与许可

- [贡献指南](CONTRIBUTING.md) · [安全策略](SECURITY.md) · [行为准则](CODE_OF_CONDUCT.md) · [变更记录](CHANGELOG.md)
- 许可：[MIT + NO CLAUDE（MITNC-1.0）](LICENSE)。**源码可见**，不属于 OSI 定义的开源许可。第三方材料遵循各自的许可证。
