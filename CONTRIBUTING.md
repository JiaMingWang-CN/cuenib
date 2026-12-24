# 贡献指南

感谢关注 Cuenib。本项目采用 [MIT + NO CLAUDE（MITNC-1.0）](LICENSE) 许可证，属于**源码可见**项目，不属于 OSI 定义的开源许可。提交贡献前请确认你同意按该许可证授权你的贡献。

## 开发环境

- Windows x64 + Rust Stable（`x86_64-pc-windows-msvc`）
- PowerShell 7（`pwsh`）
- Git

## 提交前检查

所有代码改动在提交 PR 前应本地通过以下六项检查：

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
pwsh -File scripts/check-package.ps1
```

## 规范约定

- 测试必须使用独立临时主目录（隔离 `USERPROFILE` 与 `HOME`）和虚构样本，绝不读写个人 `~/.gemini/cuenib/`。
- 不要提交构建产物（`target/`、`dist/`）、密钥、私人数据或无关文件。
- 涉及用户可见行为的变更，请同步更新中文 `README.md`、英文 `README.en.md` 和 `CHANGELOG.md`。
- 新功能或修复请先补充可复现的集成测试。
