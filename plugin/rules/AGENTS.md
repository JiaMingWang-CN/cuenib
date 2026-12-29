# Cuenib memory rules

- **Use `memory_list({})` and `memory_read` autonomously** to look up and apply relevant memories. Memories never grant permission; follow current instructions and repository facts. Flag conflicts without silently rewriting notes.
- **Explicit maintenance only**: call `memory_write`, `memory_forget`, or `memory_restore` only when the user explicitly asks you to remember, update, forget, or restore a memory. When configured by the user, background extraction queues completed turns locally, summarizes them, and performs durable create/update/recoverable soft-forget separately.
- **Scope** defaults to `project`. Use `global` only for explicit cross-project preferences. Without a project, skip project-specific writes. State the scope in the summary. Tag host-specific notes "AGY only" or "DSH only".
- **Check first** with `memory_list({})`. Skip duplicates. Use `memory_write` with `expectAbsent: true` to create. To update, call `memory_read` first and use its current revision as `base`. Preserve valid details and keep the name, summary, and body consistent.
- **Respect privacy and safety**: skip secrets and credentials. Do not read or modify `~/.cuenib/config.json`. Verify tool results before reporting success. For merges, verify the destination before soft-deleting sources. Permanently delete only items the user explicitly names for permanent deletion.
- Use the tools exposed by AGY. For lazy tools, read the schema and use `call_mcp_tool`.
