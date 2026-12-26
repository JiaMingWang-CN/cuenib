<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[简体中文](README.md)

Cuenib is a local long-term memory plugin for Antigravity (AGY) Desktop / CLI and DeepSeek Harness (DSH) on Windows x64. The v0.3.2 DSH plugin supports `0.4.0-alpha.1` and `0.4.0-alpha.2`. After upgrading to alpha.2, update the plugin to v0.3.2 and restart DSH. No version exemption is needed.

[Compatibility checks on alpha.2](docs/validation/2026-12-26-dsh-alpha2.md) used the real Headless runtime with a local mock model. [Earlier live tests on alpha.1](docs/validation/2026-12-25-dsh-windows.md) covered four Desktop modes. These have yet to be repeated on alpha.2. Two-way Desktop/CLI use remains unverified. See also [AGY live acceptance](docs/acceptance.md).

> **Upgrading from v0.1.0** — v0.2.0 uses storage format v2. Back up the full AGY store before upgrading. A v1 store triggers `ROOT_CONFLICT` and stays intact. There is no automatic migration. Keep using v0.1.0 to access v1 data, or close AGY and move the old store aside to start a fresh v2 store.

The goal is to carry personal preferences, project conventions and verified lessons into new sessions so users can avoid repeating corrections. Each memory has a name, a summary and a Markdown body. The agent sees a bounded directory first (16 KiB paginated) and reads full bodies on demand.

[Pre-release checks for v0.3.1](docs/validation/2026-12-26-task-memory-windows.md) covered four live sessions per host. AGY used the corrected heading in a fresh session. DSH initially missed the heading. After the user clarified the reporting rules, a fresh session used the project virtual environment, the new heading, and a separate section for unverified items. This round did not cover every DSH mode.

## Entry points, tools, and storage

- AGY runs `cuenib hook` for `PreInvocation`, `PreToolUse`, and `PostToolUse` matched strictly to `^update_steps$` (read-only checklist observation returning `{}`), and `cuenib mcp` for the MCP server. Both share the bundled `cuenib.exe` (no Node or Rust runtime required; target Windows systems need standard `VCRUNTIME140.dll`).
- Exposed MCP tools: `memory_list`, `memory_read`, `memory_write`, `memory_forget`, and `memory_restore`.
- In both AGY and DSH, choose one condition for `memory_write`. To create a note, set `expectAbsent=true` and `id=note.name` and omit `base`. To update a note, call `memory_read` in the current session, pass the returned `revision` as `base`, and omit `expectAbsent`.
- AGY Desktop and CLI share `~/.gemini/cuenib/`:
  - `global/`: personal preferences
  - `projects/<project-id>/`: project memories isolated by canonical workspace path, including separate subdirectories and worktrees
  - Each scope has its own `.trash/` directory.
  - Cuenib never migrates or cleans up legacy memory stores; unknown non-empty roots or unsupported format versions return `ROOT_CONFLICT` without overwriting anything.
- **DeepSeek Harness (DSH) isolated store**:
  - Delivered as a separate native Cordis Host bundle (`@local/cuenib`, built from `plugin/dsh/`) invoking the bundled `cuenib.exe dsh` over a short-lived private stdin/stdout pipe.
  - Stored strictly under the current user's `~/.dsh/cuenib/` (ignoring `DSH_HOME`), completely isolated from AGY's `~/.gemini/cuenib/` across root markers, sessions, single-use tickets, locks, caches, and trash with no fallback or cross-store sharing.
  - Project scopes follow canonical full Windows workspace paths (v2 rules); subdirectories, linked worktrees, and moved paths do not inherit the original project's memories.

## Installation (Windows x64)

1. **AGY plugin**: Download `cuenib-windows-x64.zip` and `cuenib-windows-x64.zip.sha256` from [GitHub Releases](https://github.com/JiaMingWang-CN/cuenib/releases), verify the SHA-256 checksum, and extract into `%USERPROFILE%\.gemini\config\plugins\cuenib\` (if Desktop keeps `bin\cuenib.exe` locked, restart Desktop or rename the old executable first). Optionally verify with `agy plugin validate "$env:USERPROFILE\.gemini\config\plugins\cuenib" --strict`.
2. **DSH Host bundle** — Download `cuenib-dsh-windows-x64.zip` and its `.sha256` file from the same release. Verify the checksum, extract to a dedicated folder, add it through DSH Plugin Manager, then restart DSH.

## Building and verifying locally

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

The two packaging scripts produce mutually exclusive archives (`dist/cuenib-windows-x64.zip` and `dist/cuenib-dsh-windows-x64.zip`) with SHA-256 checksums, then run smoke tests in temporary paths containing spaces and Chinese characters (plus `agy plugin validate --strict` when `agy` is available). Disabling, upgrading, or uninstalling either plugin leaves `~/.gemini/cuenib/` and `~/.dsh/cuenib/` intact.

## Maintaining memories

On the first catalog delivery in a new session, even an empty catalog reminds the agent to check for lasting user conventions before starting work and to include a final check for verified lessons or stale notes in multi-step task lists. DSH supports `standard`, `ptc`, `minimal`, and `cordis` (`chat` keeps the host allowlist): deliveries are wrapped in `<system-reminder>` and appended at the end of step messages, `ptc` prompts show `await tools.memory_*` usage, and `minimal` attaches compact core rules when `complete: true` clears the system prompt section. Later reminders fire at most once per request on explicit corrections, checklist stage/wrap-up milestones, an 8-turn interval, or a stalled/long-loop fallback; clause-scoped no-save requests (e.g. "Do not save this result to memory"), read-only, or one-off requests suppress optional save reminders for the turn, and successful mutations apply a 5-call cooldown while muting the legacy long-loop fallback. When AGY session state cannot be written, optional reminders are skipped and temporary files cleaned up without blocking work. No stop-continuation hook is registered.

In Chinese, “请记住，以后不要保存明文密码” asks the agent to remember a rule against storing plaintext passwords. “不要把这次的结果写入记忆” suppresses reminders. If AGY cannot persist that choice at turn start, Cuenib checks it again when a later call supplies the same request and saves the flag once the session state is writable.

Both hosts block direct file-write and patch tools from mutating the Cuenib storage root while leaving read-only and shell tools unaffected. Conflict and precondition errors include the current revision or conflicting ID with the next step to self-correct. Diagnostics and catalog content take priority when space is limited.

Agents should check for duplicates, skip temporary requests and sensitive information, and respect instructions against saving. Project conventions belong only to the current project. The reminder itself saves no conversation and cannot guarantee a tool call. To verify a saved convention, ask the agent to list and read it in a new session.

**Prefer asking the agent to create, edit, rename and organize memories.** Ask it to check that the name, summary and body agree. For example, “Update the package manager convention to use pnpm in both the summary and the installation command.”

Direct Markdown edits are also supported. Check the name and summary when editing the body, and save before asking the agent to continue (the plugin flags `summaryStale` and requires re-reading and merging). The filename without `.md` identifies a memory within its scope. Renaming the file invalidates old references. Deleting a file directly bypasses the plugin’s trash.

## Trash, recovery, and permission limits

In DSH CLI 0.4.0-alpha.1, `memory_write` succeeded without a prompt in `read-only` mode with either `ask` or `never`. Do not rely on this preset to prevent memory writes.

- Regular forgetting (`memory_forget`, default `permanent=false`) moves the entry into the scope’s `.trash/` under a unique `trashId` (multiple deleted versions of the same ID coexist). Inspect them via `memory_list(trash=true)` / `memory_read(trash=true)` and pass the exact `trashId` to `memory_restore`.
- **Tool-level permission limit**: Cuenib never emits `allow` or `force_ask` to override host policy. If the host grants permissions strictly by tool name (e.g., allowing `memory_forget` as a whole), it cannot prompt separately for `permanent=false` vs `permanent=true`. Plugin rules instruct the agent to pass `permanent=true` only when the user explicitly requests permanently deleting a specific entry.
- The one-time `PreToolUse` → MCP binding guards against cross-session confusion, replay, and hook failures; it does not isolate against malicious processes running under the same Windows account.

## Contributing and license

- [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Changelog](CHANGELOG.md)
- License: [MIT + NO CLAUDE (MITNC-1.0)](LICENSE). This is a **source-available** license outside the OSI definition of open source. Third-party materials retain their own licenses.
