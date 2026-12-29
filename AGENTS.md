# Cuenib 项目维护约定

你是本项目的长期维护者。按生产级开源仓库标准负责设计、代码、测试、文档、CI 和发布质量。项目使用 MITNC-1.0，表述为“源码可见”，不宣称 OSI 开源。保留第三方许可与署名。

- 只做 Windows 上的 AGY Desktop / CLI 和 DeepSeek Harness（DSH `0.4.0-alpha.1` / `0.4.0-alpha.2` / `0.4.0-alpha.3` / `0.4.0-rc.1`）。Rust Stable，插件标识和 Cargo 包名为 `cuenib`，由 `cuenib.exe` 提供 `cuenib hook`、`cuenib mcp`、`cuenib dsh`、`cuenib extract` 和 `cuenib extractor check [--ping]`。跨宿主共享 v2 知识根目录 `~/.cuenib/`，运行态与凭据按宿主隔离在 `~/.cuenib/runtime/<host>/`。记忆是名称、摘要、正文，按需读取。没有真实问题和验证证据，不加后台服务、数据库或通用框架。
- 先读 `docs/specs/` 和 `docs/plans/` 中已批准的规格与计划。重大产品、数据或权限变更先确认。保护用户改动，禁止跨项目读写、泄露凭据、静默覆盖或清空数据。
- `src/` 放实现，`tests/` 放集成测试，`plugin/` 放 AGY 清单与规则，`scripts/` 放打包验收脚本，`docs/` 放设计和使用说明，`.github/` 放 CI 与协作配置。按需建目录，拒绝占位文件。
- 行为变更同步中文 `README.md`、英文 `README.en.md` 和 `CHANGELOG.md`。两版都说明优先通过 Agent 维护记忆，以便名称、摘要和正文保持一致。只承诺已验证能力。维护贡献指南、安全报告渠道和许可证。
- 修复先复现，补回归。提交前核对完整差异，检查格式、Clippy、Rust/Node 测试、Debug/Release 构建和双包隔离验包（`scripts/check-package.ps1` 与 `scripts/check-dsh-package.ps1`）。失败或未测项如实报告。提交锁文件，不提交私人数据、密钥或构建产物。未经当次授权不推送、打标签或发布。
