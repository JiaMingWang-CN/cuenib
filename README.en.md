<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[简体中文](README.md)

Cuenib is a local long-term memory plugin for Antigravity Desktop and CLI on Windows. `v0.1.0` has passed 19 multi-process integration tests, hook latency benchmarks, `agy plugin validate --strict`, and live local acceptance on **AGY CLI 1.6.4** and **AGY Desktop 44.9.1** (including bidirectional sync, worktree sharing, cross-project isolation, manual-edit merge, soft trash/restore, permission-deny boundaries, and manual Desktop allow-once/deny approval prompts). Clean minimal Windows container checks without `VCRUNTIME140.dll` remain pending. See [docs/acceptance.md](docs/acceptance.md).

The goal is to carry personal preferences, project conventions and verified lessons into new sessions so users can avoid repeating corrections. Each memory has a name, a summary and a Markdown body. The agent sees a bounded directory first (16 KiB paginated) and reads full bodies on demand.

## Entry points, tools, and storage

- The host runs `cuenib hook` for `PreInvocation` and `PreToolUse`, and `cuenib mcp` for the MCP server. Both share the bundled `cuenib.exe` (no Node or Rust runtime required; target Windows systems need standard `VCRUNTIME140.dll`).
- Exposed MCP tools: `memory_list`, `memory_read`, `memory_write`, `memory_forget`, and `memory_restore`.
- Desktop and CLI share `~/.gemini/cuenib/`:
  - `global/`: personal preferences
  - `projects/<project-id>/`: project memories isolated by local Git common directory (or canonical non-git root)
  - Each scope has its own `.trash/` directory.
  - Cuenib never migrates or cleans up legacy memory stores; unknown non-empty roots or unsupported format versions return `ROOT_CONFLICT` without overwriting anything.

## Installation (Windows x64)

1. Download `cuenib-windows-x64.zip` and `cuenib-windows-x64.zip.sha256` from [GitHub Releases](https://github.com/JiaMingWang-CN/cuenib/releases) and verify the SHA-256 checksum.
2. Extract the archive contents into `%USERPROFILE%\.gemini\config\plugins\cuenib\` (when upgrading while Desktop keeps `bin\cuenib.exe` locked, restart Desktop or rename the old executable first).
3. Optionally verify with `agy plugin validate "$env:USERPROFILE\.gemini\config\plugins\cuenib" --strict`.

## Building and verifying locally

```powershell
cargo fmt --all -- --check
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
pwsh -File scripts/check-package.ps1
```

The packaging script produces `dist/plugin/`, `dist/cuenib-windows-x64.zip`, and its SHA-256 checksum, then runs dual-entry smoke tests in a temporary path containing spaces and Chinese characters (plus `agy plugin validate --strict` when `agy` is available). Upgrading or uninstalling the plugin directory leaves user memories under `~/.gemini/cuenib/` intact.

## Maintaining memories

**Prefer asking the agent to create, edit, rename and organize memories.** Ask it to check that the name, summary and body agree. For example, “Update the package manager convention to use pnpm in both the summary and the installation command.”

Direct Markdown edits are also supported. Check the name and summary when editing the body, and save before asking the agent to continue (the plugin flags `summaryStale` and requires re-reading and merging). The filename without `.md` identifies a memory within its scope. Renaming the file invalidates old references. Deleting a file directly bypasses the plugin’s trash.

## Trash, recovery, and permission limits

- Regular forgetting (`memory_forget`, default `permanent=false`) moves the entry into the scope’s `.trash/` under a unique `trashId` (multiple deleted versions of the same ID coexist). Inspect them via `memory_list(trash=true)` / `memory_read(trash=true)` and pass the exact `trashId` to `memory_restore`.
- **Tool-level permission limit**: Cuenib never emits `allow` or `force_ask` to override host policy. If the host grants permissions strictly by tool name (e.g., allowing `memory_forget` as a whole), it cannot prompt separately for `permanent=false` vs `permanent=true`. Plugin rules instruct the agent to pass `permanent=true` only when the user explicitly requests permanently deleting a specific entry.
- The one-time `PreToolUse` → MCP binding guards against cross-session confusion, replay, and hook failures; it does not isolate against malicious processes running under the same Windows account.

## Contributing and license

- [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Changelog](CHANGELOG.md)
- License: [MIT + NO CLAUDE (MITNC-1.0)](LICENSE). This is a **source-available** license outside the OSI definition of open source. Third-party materials retain their own licenses.
