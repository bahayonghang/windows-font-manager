# Expose a native AI Agent control surface over the same UI-free core

In addition to the GPUI desktop UI, this app is designed to be called and managed directly by AI Agents via a native Rust CLI (`--json`), a built-in MCP server (stdio / local loopback), and an optional authenticated `127.0.0.1` API. Every operation—scanning, searching, checking glyph/script coverage or licence verdicts, activating/deactivating Faces, managing Collections/Tags/Snapshots/Trash—flows through the UI-free `font-core` and `win-fonts` crates rather than through GPUI views, so human UI actions and Agent tool calls share one source of truth.

## Considered Options

- **GUI-first, bolt on a separate Node MCP wrapper later** (as `ref/FontManager` did with an axum server plus `mcp/index.mjs`): duplicates routing/wiring, requires a Node runtime, and tends to leave business logic trapped inside UI state.
- **CLI-only without MCP**: forces every Agent host to wrap shell commands and parse ad-hoc flags instead of discovering typed tools and schemas directly.

## Consequences

- Business logic and state mutations never live in `crates/app` views; GPUI stays a thin presentation layer over `font-core` and `win-fonts`.
- Agent access is permission-tiered: read-only inspection is open by default; reversible mutations (Activate/Deactivate/Session activation, Collections/Tags/Snapshots, move to Trash) are audited and pair with Snapshots for rollback; irreversible or broad actions (empty Trash, bulk deactivate, untrusted import paths) require an explicit opt-in gate. System fonts (`%SystemRoot%\Fonts`, HKLM) remain read-only for both GUI and Agents.
- Network exposure is strictly loopback (`127.0.0.1`) with a local token when enabled; stdio MCP and CLI require no open port.
- A later ticket must settle single-writer coordination (IPC / loopback delegation vs file locking) so a headless Agent call updates an already-running GPUI window without racing state files.
