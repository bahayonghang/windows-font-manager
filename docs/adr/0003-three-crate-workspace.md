# Three crates: UI-free domain core, isolated Win32 font plumbing, GPUI app

The workspace splits into `font-core` (faces, families, libraries, scanning, persistence; no UI and no Win32), `win-fonts` (the only crate allowed to call `AddFontResourceW`, touch the per-user font registry or broadcast `WM_FONTCHANGE`) and `app` (GPUI Kit views and design tokens). Activation mistakes change what every application on the machine sees, so that surface is kept small and auditable, and the domain logic stays testable with plain `cargo test` without a window or a real registry.

## Considered Options

- **Single crate with module folders**: less ceremony, but nothing stops a view from calling Win32 directly, and domain tests would compile the whole GPUI stack.

## Consequences

- Dependency direction is `app -> win-fonts -> font-core` and `app -> font-core`; `font-core` depends on neither.
- Keeping `font-core` and `win-fonts` free of GPUI also lets the planned AI Agent surface (CLI / MCP, [ADR-0004](0004-agent-first-control-surface.md)) drive the exact same core without opening a window.
- New Win32 calls for fonts go into `win-fonts`; window-material calls (DWM, `SystemParametersInfoW`) stay in `app` because they are presentation.
