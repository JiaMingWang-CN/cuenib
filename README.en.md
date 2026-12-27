<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[简体中文](README.md)

Cuenib is a local long-term memory plugin for Antigravity (AGY) Desktop / CLI and DeepSeek Harness (DSH) on Windows x64. The v0.3.3 DSH plugin supports `0.4.0-alpha.1`, `0.4.0-alpha.2`, `0.4.0-alpha.3`, and `0.4.0-rc.1` with no version exemption needed.

Both [compatibility checks on 0.4.0-rc.1](docs/validation/2026-12-27-dsh-rc1.md) and [compatibility checks on alpha.2](docs/validation/2026-12-26-dsh-alpha2.md) used the real Headless runtime with a local mock model (`alpha.1`/`alpha.2` were not re-run and `alpha.3` was not tested standalone). [Earlier live tests on alpha.1](docs/validation/2026-12-25-dsh-windows.md) covered four Desktop modes. These have yet to be repeated on `alpha.2` or `rc.1`. Two-way Desktop/CLI use remains unverified. See also [AGY live acceptance](docs/acceptance.md).

> **Upgrade notice (no automatic migration)**: v0.3.3 and later unify the v2 knowledge root for AGY and DSH under `~/.cuenib/` while isolating runtime state under `~/.cuenib/runtime/agy/` and `~/.cuenib/runtime/dsh/`. Runtime code never probes, migrates, falls back to, or cleans up legacy `~/.gemini/cuenib/` or `~/.dsh/cuenib/`. See **Manual upgrade and merge** below.

> **Upgrading from v0.1.0** — v0.2.0 and later use storage format v2. Back up the full AGY store before upgrading. A v1 store triggers `ROOT_CONFLICT` and stays intact with no automatic migration.

The goal is to carry personal preferences, project conventions and verified lessons into new sessions so users can avoid repeating corrections. Each memory has a name, a summary and a Markdown body. The agent sees a bounded directory first (16 KiB paginated) and reads full bodies on demand.

[Pre-release checks for v0.3.1](docs/validation/2026-12-26-task-memory-windows.md) covered four live sessions per host. AGY used the corrected heading in a fresh session. DSH initially missed the heading. After the user clarified the reporting rules, a fresh session used the project virtual environment, the new heading, and a separate section for unverified items. This round did not cover every DSH mode.

## Entry points, tools, and storage

- AGY runs `cuenib hook` for `PreInvocation`, `PreToolUse`, and `PostToolUse` matched strictly to `^update_steps$` (read-only checklist observation returning `{}`), and `cuenib mcp` for the MCP server. Both share the bundled `cuenib.exe` (no Node or Rust runtime required; target Windows systems need standard `VCRUNTIME140.dll`).
- Exposed MCP tools: `memory_list`, `memory_read`, `memory_write`, `memory_forget`, and `memory_restore`.
- In both AGY and DSH, choose one condition for `memory_write`. To create a note, set `expectAbsent=true` and `id=note.name` and omit `base`. To update a note, call `memory_read` in the current session, pass the returned `revision` as `base`, and omit `expectAbsent`.
- AGY Desktop, AGY CLI, and DeepSeek Harness (DSH) share the neutral v2 knowledge root `~/.cuenib/` (resolved from `USERPROFILE`, falling back to `HOME`, ignoring `DSH_HOME`):
  - `cuenib.root.json`: v2 root marker (unknown extension fields are ignored for forward compatibility)
  - `global/`: shared personal preferences across hosts
  - `projects/<project-id>/`: project memories isolated by canonical full workspace path (subdirectories and separate worktrees stay independent)
  - Each scope keeps its own `.trash/`, shared `.meta.json` baseline, and `.lock` read/write lock.
  - `runtime/agy/{bindings,sessions}/` and `runtime/dsh/{dsh-tickets,sessions}/`: isolated per-host runtime state and one-time credentials. Even identical `session_id` values never share read proofs, delivery state, reminders, or credentials across hosts.
  - **Concurrency & degradation**: Cooperating processes take Win32 shared read / exclusive write locks (max 3 s per lock, 8 s shared request budget; steady-state scans perform zero cache writes and take no exclusive lock). Lock timeouts return `IO_ERROR` without committing on explicit write/read; auto-delivery degrades before output with a plain-text notice without clobbering confirmed baselines, and preserves pending state if post-output confirmation fails.
  - Cuenib never migrates or cleans up legacy memory stores; unknown non-empty roots, v1/corrupt markers, reparse points, or hard links return `ROOT_CONFLICT` / `SCOPE_DENIED` / `UNSAFE_REPLACE` without overwriting anything.
- **DeepSeek Harness (DSH) native integration**:
  - Delivered as a separate native Cordis Host bundle (`@local/cuenib`, built from `plugin/dsh/`) invoking the bundled `cuenib.exe dsh` over a short-lived private stdin/stdout pipe (locked once to the `dsh` host identity).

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

The two packaging scripts produce mutually exclusive archives (`dist/cuenib-windows-x64.zip` and `dist/cuenib-dsh-windows-x64.zip`) with SHA-256 checksums, then run smoke tests in temporary paths containing spaces and Chinese characters (plus `agy plugin validate --strict` when `agy` is available). Disabling, upgrading, or uninstalling either plugin leaves `~/.cuenib/` (and any legacy stores) intact.

## Manual upgrade and merge (from separate v0.3.0–v0.3.2 stores to `~/.cuenib/`)

1. **Prerequisites & backup**: Close all old and new hosts and related processes, then back up source stores (`~/.gemini/cuenib/`, `~/.dsh/cuenib/`) and any existing target store in full. Verify v2 markers and absence of unsafe links; stop if pending `.tx-*` journals, staging dirs, or ambiguous ownership files appear, and resolve them on an isolated copy first. Always **exclude** `runtime/`, `.lock`, and `.tmp` files.
2. **Single-store copy (empty target only)**:
   - *Path A*: Copy a valid v2 `cuenib.root.json` first, then copy `global/` and `projects/` (keeping `.workspace.json`, valid `.meta.json`, `.trash/`, and `.trash-meta.json`). Copying only knowledge dirs without `cuenib.root.json` returns `ROOT_CONFLICT` and leaves originals untouched.
   - *Path B*: Start the new build once to initialize an empty `~/.cuenib/`, exit completely, then copy `global/` and `projects/` while keeping the target `cuenib.root.json`.
3. **Dual-store merge (on isolated copies, never overwrite whole folders)**:
   - Merge `global/` only with `global/`. Verify project folder keys and `.workspace.json` refer to the same canonical full path; stop if ownership disagrees.
   - Match active notes by normalized name and resolve same-name/different-content conflicts manually (renames must update both filename and Frontmatter `name`).
   - Pick each `.meta.json` entry from the chosen source to preserve `summaryStale` warnings; rebuild baseline only after reviewing both summary and body on manually merged notes.
   - Merge `.trash/` and `.trash-meta.json` by `trashId`; stop and preserve both copies on conflicting content or metadata for the same `trashId`.
4. **Activation & rollback**: Verify active entries, trash entries, and project ownership before enabling. Unupgraded v0.3.x plugins keep writing to legacy directories and do not sync to `~/.cuenib/`. To roll back, disable the new build and preserve the scene without overwriting legacy stores.

## Maintaining memories

On the first catalog delivery in a new session, even an empty catalog reminds the agent to check for lasting user conventions before starting work and to include a final check for verified lessons or stale notes in multi-step task lists. DSH supports `standard`, `ptc`, `minimal`, and `cordis` (`chat` keeps the host allowlist): deliveries are wrapped in `<system-reminder>` and appended at the end of step messages, `ptc` prompts show `await tools.memory_*` usage, and `minimal` attaches compact core rules when `complete: true` clears the system prompt section. Later reminders fire at most once per request on explicit corrections, checklist stage/wrap-up milestones, an 8-turn interval, or a stalled/long-loop fallback; clause-scoped no-save requests (e.g. "Do not save this result to memory"), read-only, or one-off requests suppress optional save reminders for the turn, and successful mutations apply a 5-call cooldown while muting the legacy long-loop fallback. When AGY session state cannot be written, optional reminders are skipped and temporary files cleaned up without blocking work. No stop-continuation hook is registered.

In Chinese, “请记住，以后不要保存明文密码” asks the agent to remember a rule against storing plaintext passwords. “不要把这次的结果写入记忆” suppresses reminders. If AGY cannot persist that choice at turn start, Cuenib checks it again when a later call supplies the same request and saves the flag once the session state is writable.

Both hosts block direct file-write and patch tools from mutating `~/.cuenib/` (both knowledge dirs and all host `runtime/` subdirs), while leaving read-only tools, shell tools, adjacent same-prefix folders, and deprecated legacy directories unaffected. Conflict and precondition errors include the current revision or conflicting ID with the next step to self-correct. Diagnostics and catalog content take priority when space is limited.

Because knowledge is shared across hosts, prefer host-agnostic conventions and lessons; when recording a host-specific tip, prefix its summary with `"仅 AGY："` / `"仅 DSH："` (or host tag).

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
