# Four-crate workspace with dual binaries and Named Pipe single-writer coordination

The workspace expands from the initial three-crate layout ([ADR-0003](0003-three-crate-workspace.md)) to four crates (`font-core`, `win-fonts`, `wfm`, `app`) shipping two Windows binaries: `windows-font-manager.exe` (Windows GUI subsystem, GPUI) and `wfm.exe` (console subsystem, UI-free CLI `--json`, stdio MCP server, and optional `127.0.0.1` HTTP API / Streamable HTTP MCP host). Keeping `wfm` as a dedicated crate preserves `win-fonts` as a small, auditable Win32 font-plumbing layer and lets `wfm.exe` compile and run without linking GPUI or DirectX, while avoiding the Windows GUI subsystem limitation that detaches stdin/stdout from console pipes.

## Considered Options

- **Three crates, hosting `wfm.exe` inside `win-fonts`** (original ADR-0003 boundary): keeps the crate count unchanged, but mixes HTTP/MCP/CLI protocol handling and permission policy into the security-sensitive Win32 registry/GDI crate.
- **Single GUI binary with runtime console attachment**: requires `AttachConsole` workarounds that still break reliable stdio MCP piping or flash console windows on launch.
- **GUI-hosted HTTP API only (requiring the window to stay open)**: simpler concurrency, but blocks headless Agent and CLI workflows when the desktop window is closed.

## Consequences

- Dependency direction becomes `app -> wfm -> {win-fonts, font-core}` and `win-fonts -> font-core`; `font-core` depends on neither Win32 nor UI.
- `wfm::FontService` becomes the single high-level application seam shared by GPUI views, CLI, stdio MCP, and HTTP API, making end-to-end orchestration testable with an injected fake activator.
- When `windows-font-manager.exe` (or `wfm serve`) is running, it owns a local Named Pipe single-writer endpoint so headless `wfm` mutations forward through the active host and refresh the GUI immediately; when no host is running, `wfm` falls back to file-locked direct execution against SQLite and `win-fonts`.
- Once `crates/wfm` is introduced, references to the earlier three-crate shape in [ADR-0003](0003-three-crate-workspace.md) are superseded by this decision while preserving every Win32 isolation invariant.
