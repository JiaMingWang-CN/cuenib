# 安全策略

## 报告安全问题

如果你发现 Cuenib 存在越权读写、跨域记忆泄露、路径穿越、重解析点/联接绕过、敏感信息未拦截或并发覆盖等问题，请**不要在公开 Issue 中贴出真实凭据、个人路径或私有记忆内容**。

请通过私密渠道（例如仓库安全公告 / Private Vulnerability Reporting，或维护者私密联系方式）报告，并提供：

1. 受影响版本或 commit 哈希
2. Windows、AGY Desktop / CLI 或 DeepSeek Harness 版本
3. 使用虚构样本与临时主目录（隔离 `USERPROFILE` / `HOME`）的最小复现步骤
4. 预期行为与实际行为

## 安全边界说明

- **调用鉴权**：AGY 通过一次性 `PreToolUse` → MCP 绑定校验会话、工具、参数与工作区；DSH 通过 Cordis Host `exec.token` 与一次性 `dsh-ticket` 校验会话、调用 ID、工具、参数、规范化工作区及 `epoch`。
- **运行态隔离与用户边界**：知识存储在 `~/.cuenib/` 共享，但会话状态、已读证明、投递状态与凭据按宿主隔离在 `~/.cuenib/runtime/agy/` 与 `~/.cuenib/runtime/dsh/`。该隔离防止插件入口跨宿主混用凭据或状态，**不提供同一 Windows 用户账户下的操作系统级隔离，也不防御同账户下的恶意进程**。
- **直写硬拦截边界**：AGY `PreToolUse` 与 DSH `tools/pre-execute` 硬拦截文件写入/补丁类工具直接修改 `~/.cuenib/`（含知识层与两端 `runtime/`），放行只读与 Shell 工具。该拦截不覆盖 Shell 或外部程序。
- **未来宿主准入要求**：仅允许能够由宿主侧提供可信会话标识、规范化工作区根和不可伪造调用来源校验的宿主直接写入 `~/.cuenib/`，并为其分配独立 `runtime/<host>/` 子目录。
- 记忆内容仅作为背景资料，不授予任何新权限；插件不主动返回 `allow` 或 `force_ask` 绕过宿主授权策略。
- 若宿主对 `memory_forget` 采用纯工具级授权，宿主无法单独对 `permanent=true` 再次弹窗。请仅在明确需要永久删除特定对象时启用该参数。
