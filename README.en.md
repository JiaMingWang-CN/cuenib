<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/cuenib/kit/svg/horizontal-dark.svg">
    <img src="docs/brand/cuenib/kit/svg/horizontal-light.svg" alt="Cuenib" width="320">
  </picture>
</h1>

[简体中文](README.md)

Cuenib is a local long-term memory plugin for Antigravity (AGY) Desktop / CLI and DeepSeek Harness (DSH) on Windows x64. The v0.4.0 DSH plugin supports `0.4.0-alpha.1`, `0.4.0-alpha.2`, `0.4.0-alpha.3`, and `0.4.0-rc.1` with no version exemption needed.

Both [compatibility checks on 0.4.0-rc.1](docs/validation/2026-12-27-dsh-rc1.md) and [compatibility checks on alpha.2](docs/validation/2026-12-26-dsh-alpha2.md) used the real Headless runtime with a local mock model (`alpha.1`/`alpha.2` were not re-run and `alpha.3` was not tested standalone). [Earlier live tests on alpha.1](docs/validation/2026-12-25-dsh-windows.md) covered four Desktop modes. These have yet to be repeated on `alpha.2` or `rc.1`. Two-way Desktop/CLI use remains unverified. See also [AGY live acceptance](docs/acceptance.md).

> **Upgrade notice (no automatic migration)**: v0.3.3 and later unify the v2 knowledge root for AGY and DSH under `~/.cuenib/` while isolating runtime state under `~/.cuenib/runtime/agy/` and `~/.cuenib/runtime/dsh/`. Runtime code never probes, migrates, falls back to, or cleans up legacy `~/.gemini/cuenib/` or `~/.dsh/cuenib/`. See **Manual upgrade and merge** below.

> **Upgrading from v0.1.0** — v0.2.0 and later use storage format v2. Back up the full AGY store before upgrading. A v1 store triggers `ROOT_CONFLICT` and stays intact with no automatic migration.

The goal is to carry personal preferences, project conventions and verified lessons into new sessions so users can avoid repeating corrections. Each memory has a name, a summary and a Markdown body. The agent sees a bounded directory first (16 KiB paginated) and reads full bodies on demand.

[Pre-release checks for v0.3.1](docs/validation/2026-12-26-task-memory-windows.md) covered four live sessions per host. AGY used the corrected heading in a fresh session. DSH initially missed the heading. After the user clarified the reporting rules, a fresh session used the project virtual environment, the new heading, and a separate section for unverified items. This round did not cover every DSH mode.

## Optional Background Memory Extractor

Cuenib removes the five legacy proactive write reminders and the empty-catalog save prompt. The main Agent may call `memory_list` / `memory_read` autonomously, and calls `memory_write` / `memory_forget` / `memory_restore` only when the user explicitly asks. **When the extractor is unconfigured, disabled, invalid, or unreachable, there is no automatic save fallback.**

Initialize `~/.cuenib/` via a host session or `cuenib extractor check` first (zero network; initializes empty/missing roots as v2). Then create `~/.cuenib/config.json` manually (strongly prefer `env:` instead of plaintext keys):

```json
{
  "extractor": {
    "enabled": true,
    "allowForget": true,
    "logConversations": false,
    "provider": "deepseek",
    "modelName": "deepseek-chat",
    "apiKey": "env:DEEPSEEK_API_KEY",
    "url": "https://api.deepseek.com",
    "reasoningEffort": "",
    "intervalTurns": 5
  }
}
```

- **Disabled by default**: `enabled` defaults to `false`; outbound requests and local queue persistence only happen when explicitly set to `true`.
- **Collection and async batching**: Both hosts emit unified turns (user text, visible assistant replies, tool calls and results with large-noise folding and basic redaction) into a per-host, per-session local file queue (`~/.cuenib/runtime/<host>/extractor/queue/`). A single-session Rust worker drains the queue when any trigger hits: `intervalTurns` accumulated (default 5, range 1–64), 6,000 cleaned characters, a substantive code edit or error-fix-verify turn, a reliable end/project-switch signal, or after 5 minutes of idle time (then exits). Consumed raw queue files are deleted immediately.
- AGY waits up to 30 seconds by default for the final transcript entry. Incomplete turns stay queued for the next worker in the same session. Both hosts pause processing and preserve pending turns if the generation marker is empty, truncated, or malformed.
- **Two-step curation**: Step 1 maintains a rolling 5-field session summary (backend-only, never injected into the main Agent). Step 2 retrieves relevant active memories from the current project and global scope and returns `create`, `update`, recoverable soft `forget`, or `skip`. Step 2 retries reuse the persisted Step 1 checkpoint; cross-session conflicts trigger one re-read and re-plan.
- The summary prompt prioritizes outcomes, confirmed choices, troubleshooting evidence and open questions. The curator asks for new evidence and distinguishes user decisions from agent suggestions. Models can still misinterpret these, so check consequential decisions against the original conversation.
- **Permissions and explicit-first**: `allowForget` defaults to `true` (reversible soft-delete to `.trash` only; permanent delete is always forbidden). Setting `allowForget: false` skips forget actions with log reason `forget_unauthorized` without blocking sibling actions. When the user explicitly asks to remember something, the main Agent writes immediately via memory tools; background curation skips already-covered facts while still extracting distinct troubleshooting lessons from the same turn. Explicit `memory_forget` rotates the session generation and purges stale queued turns and rolling summaries.
- **Local privacy filter**: Turns are excluded locally before queueing only when the user explicitly forbids remembering, saving to memory, or sending data to external models/third parties. Read-only, one-off, or implementation restrictions do not block extraction. Basic redaction does not catch every secret.
- **Diagnostics**: `extractor.log` (256 KiB rotating) records validation reasons, session hashes, attempt counts, and error categories without conversation text. `extractor.logConversations` (default off) retains up to 1 MiB of redacted summaries and evidence in `~/.cuenib/runtime/<host>/extractor/conversations.jsonl`.
- **Shell boundary**: DSH blocks `read`, `read_file`, `read_image`, and `str_replace_editor` from reading `~/.cuenib/config.json`, and both hosts block direct writes to `~/.cuenib/`. Neither rules nor tool guards isolate Shell access.
- **Diagnostics CLI**: Run `cuenib extractor check` (offline by default) or `cuenib extractor check --ping` (sends one synthetic probe with no user data).
- **Validation status**: This refactor passed isolated automated tests, dual-package verification, and hook latency benchmarks. Live interactive sessions on AGY/DSH and real external model runs remain unverified. Earlier records: [initial extractor checks](docs/validation/2026-12-27-decoupled-extractor-windows.md) and [dual-track trigger checks](docs/validation/2026-12-28-dual-track-extractor-windows.md).

## Entry points, tools, and storage

- AGY runs `cuenib hook` for `PreInvocation`, `PreToolUse`, `PostToolUse` (`matcher: ".*"` to pair tool results; zero-lock `{}` fast return when extraction is disabled), and `Stop`, and `cuenib mcp` for the MCP server. Both share the bundled `cuenib.exe` (no Node or Rust runtime required; target Windows systems need standard `VCRUNTIME140.dll`).
- Exposed MCP tools: `memory_list`, `memory_read`, `memory_write`, `memory_forget`, and `memory_restore`.
- In both AGY and DSH, choose one condition for `memory_write`. To create a note, set `expectAbsent=true` and `id=note.name` and omit `base`. To update a note, call `memory_read` in the current session, pass the returned `revision` as `base`, and omit `expectAbsent`.
- AGY Desktop, AGY CLI, and DeepSeek Harness (DSH) share the neutral v2 knowledge root `~/.cuenib/` (resolved from `USERPROFILE`, falling back to `HOME`, ignoring `DSH_HOME`):
  - `cuenib.root.json`: v2 root marker (unknown extension fields are ignored for forward compatibility)
  - `global/`: shared personal preferences across hosts
  - `projects/<project-id>/`: project memories isolated by canonical full workspace path (subdirectories and separate worktrees stay independent)
  - Each scope keeps its own `.trash/`, shared `.meta.json` baseline, and `.lock` read/write lock.
  - `runtime/agy/{bindings,sessions,extractor}/` and `runtime/dsh/{dsh-tickets,sessions,extractor}/`: isolated per-host runtime state, one-time credentials, and extractor state (progress, forgetting generation, logs). Even identical `session_id` values never share read proofs, delivery state, extractor progress, or credentials across hosts.
  - **Concurrency & degradation**: Cooperating processes take Win32 shared read / exclusive write locks (max 3 s per lock, 8 s shared request budget; steady-state scans perform zero cache writes and take no exclusive lock). Lock timeouts return `IO_ERROR` without committing on explicit write/read; auto-delivery degrades before output with a plain-text notice without clobbering confirmed baselines, and preserves pending state if post-output confirmation fails.
  - Cuenib never migrates or cleans up legacy memory stores; unknown non-empty roots, v1/corrupt markers, reparse points, or hard links return `ROOT_CONFLICT` / `SCOPE_DENIED` / `UNSAFE_REPLACE` without overwriting anything.
- **DeepSeek Harness (DSH) native integration**:
  - Delivered as a separate native Cordis Host bundle (`@local/cuenib`, built from `plugin/dsh/`) invoking the bundled `cuenib.exe dsh` over a short-lived private stdin/stdout pipe (locked once to the `dsh` host identity).

## Installation (Windows x64)

1. **AGY plugin**: Download `cuenib-windows-x64.zip` and `cuenib-windows-x64.zip.sha256` from [GitHub Releases](https://github.com/JiaMingWang-CN/cuenib/releases), verify the SHA-256 checksum, and extract into `%USERPROFILE%\.gemini\config\plugins\cuenib\` (if Desktop keeps `bin\cuenib.exe` locked, restart Desktop or rename the old executable first). Optionally verify with `agy plugin validate "$env:USERPROFILE\.gemini\config\plugins\cuenib" --strict`.
2. **DSH Host bundle** — Download `cuenib-dsh-windows-x64.zip` and its `.sha256` file from the same release. Verify the checksum, extract to a dedicated folder, add it through DSH Plugin Manager, then restart DSH.

## Building and verifying locally

AGY package validation requires `python` on PATH to inspect the Windows executable’s PE import table.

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

A new session receives a bounded catalog, including an explicit status when it is empty. DSH supports `standard`, `ptc`, `minimal`, and `cordis` (`chat` follows the host allowlist). It wraps catalogs in `<system-reminder>` and appends them to step messages. The `ptc` mode shows `await tools.memory_*` usage, and `minimal` attaches compact core rules when the host clears the system rules. With background extraction enabled, both hosts collect completed turns and hand them to the background worker for batched or event-driven curation (see **Optional Background Memory Extractor** above).

“请记住，以后不要保存明文密码” expresses a lasting rule against storing plaintext passwords. The local privacy filter excludes a turn only when the full user input explicitly asks not to remember it or save it to memory, or forbids sending it externally or to an external model or third parties. Read-only, one-off, temporary, and implementation restrictions such as “Fix this bug, but do not modify the public API” no longer suppress extraction: the turn is still sent after basic redaction so the configured model can decide what is worth keeping, with instructions not to save the temporary constraints themselves. To keep a turn from being sent to the configured model, say explicitly “Do not remember this” or “Do not send this to an external model.”

Both hosts block direct file writes and patches to `~/.cuenib/`. DSH also blocks four supported read tools from accessing `~/.cuenib/config.json` directly, as described above. Conflict and precondition errors provide the current revision or conflicting ID when available, with the next step to resolve the issue.

Because knowledge is shared across hosts, prefer host-agnostic conventions and lessons; when recording a host-specific tip, prefix its summary with `"仅 AGY："` / `"仅 DSH："` (or host tag).

Agents should check for duplicates, skip temporary requests and sensitive information, and respect instructions against saving. Project conventions belong only to the current project. The catalog helps the agent find relevant memories. To verify a saved convention, ask the agent to list and read it in a new session.

**Prefer asking the agent to create, edit, rename and organize memories.** Ask it to check that the name, summary and body agree. For example, “Update the package manager convention to use pnpm in both the summary and the installation command.”

Direct Markdown edits are also supported. Check the name and summary when editing the body, and save before asking the agent to continue (the plugin flags `summaryStale` and requires re-reading and merging). The filename without `.md` identifies a memory within its scope. Renaming the file invalidates old references. Deleting a file directly bypasses the plugin’s trash.

## Trash, recovery, and permission limits

In DSH CLI 0.4.0-alpha.1, `memory_write` succeeded without a prompt in `read-only` mode with either `ask` or `never`. Do not rely on this preset to prevent memory writes.

- Regular forgetting (`memory_forget`, default `permanent=false`) moves the entry into the scope’s `.trash/` under a unique `trashId` (multiple deleted versions of the same ID coexist). Inspect them via `memory_list(trash=true)` / `memory_read(trash=true)` and pass the exact `trashId` to `memory_restore`. Soft forgetting preserves the active entry if trash metadata is corrupt or unreadable. Restoring or permanently purging a trash entry removes its metadata record. If synchronization fails after the operation commits, the result includes `META_NOT_SYNCED`.
- **Tool-level permission limit**: Cuenib never emits `allow` or `force_ask` to override host policy. If the host grants permissions strictly by tool name (e.g., allowing `memory_forget` as a whole), it cannot prompt separately for `permanent=false` vs `permanent=true`. Plugin rules instruct the agent to pass `permanent=true` only when the user explicitly requests permanently deleting a specific entry.
- The one-time `PreToolUse` → MCP binding guards against cross-session confusion, replay, and hook failures; it does not isolate against malicious processes running under the same Windows account.

## Contributing and license

- [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md) · [Changelog](CHANGELOG.md)
- License: [MIT + NO CLAUDE (MITNC-1.0)](LICENSE). This is a **source-available** license outside the OSI definition of open source. Third-party materials retain their own licenses.
