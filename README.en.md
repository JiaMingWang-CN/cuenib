<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[简体中文](README.md)

Cuenib is a local memory plugin for Antigravity Desktop and CLI on Windows. It is still in design and feasibility testing. There is no installable release yet. Probe results do not establish support in the finished plugin.

The goal is to carry personal preferences, project conventions and verified lessons into new sessions so users can avoid repeating corrections. Each memory has a name, a summary and a Markdown body. The agent sees a directory first and reads details on demand.

## Planned commands and storage

The host will run `cuenib hook` for hooks and `cuenib mcp` for the MCP server. Both entry points use the bundled `cuenib.exe`. These commands are not available yet.

Desktop and CLI will share `~/.gemini/cuenib/`. Personal preferences belong in `global/` and project memories in `projects/<project-id>/`. Cuenib will leave existing memory stores untouched.

## Maintaining memories

**Prefer asking the agent to create, edit, rename and organize memories.** Ask it to check that the name, summary and body agree. For example, “Update the package manager convention to use pnpm in both the summary and the installation command.”

The design also allows direct Markdown edits. Check the name and summary when editing the body, and save before asking the agent to continue. The filename without `.md` identifies a memory within its scope. Renaming the file invalidates old references. Deleting a file directly bypasses the plugin’s trash.

## License

[MIT + NO CLAUDE (MITNC-1.0)](LICENSE). This is a source-available license outside the OSI definition of open source. Third-party materials retain their own licenses.
