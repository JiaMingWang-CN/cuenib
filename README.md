<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[English](README.en.md)

Cuenib 是面向 Windows 上 Antigravity Desktop 和 CLI 的本地长期记忆插件。项目目前处于设计和技术验证阶段，尚无可安装版本。临时实验结果不代表正式插件已通过验收。

目标是让 Agent 在新会话中延续个人偏好、项目约定和经过验证的经验，减少重复纠正。每条记忆由名称、摘要和 Markdown 正文组成。先看目录，需要时再读正文。

## 规划中的命令与存储

宿主将通过 `cuenib hook` 处理 Hook 事件，通过 `cuenib mcp` 启动 MCP 服务。两个入口共用插件自带的 `cuenib.exe`，目前尚不可运行。

Desktop 和 CLI 将共用 `~/.gemini/cuenib/`。个人偏好存放在 `global/`，项目记忆存放在 `projects/<项目标识>/`。Cuenib 不会自动迁移或清理旧库。

## 记忆维护建议

**建议优先通过 Agent 创建、修改、重命名和整理记忆**，让它一起核对名称、摘要和正文，避免三者不一致。例如，“请更新包管理器约定，把安装命令和摘要一起改成 pnpm。”

设计允许直接编辑 Markdown。手动编辑时请同步检查名称和摘要，保存后再让 Agent 继续修改。文件名去掉 `.md` 后是该范围内的 ID，改文件名会使原引用失效。直接从文件系统删除会绕过插件回收站。

## 许可

[MIT + NO CLAUDE（MITNC-1.0）](LICENSE)。源码可见，不属于 OSI 定义的开源许可。第三方材料遵循各自的许可证。
