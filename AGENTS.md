# Windows Font Manager

Native Windows font manager in Rust + GPUI Kit with a Windows 11 Mica look, built for both desktop use and direct AI Agent control (native CLI / MCP / local API). It scans system, per-user and **Library** fonts, previews every **Face** in its own letterforms, and **Activates** / **Deactivates** fonts in place. The product scope is modelled on `ref/FontManager`; the plan and priorities live in [.trellis/research/reference-fontmanager.md](.trellis/research/reference-fontmanager.md).

Use the vocabulary in [GLOSSARY.md](GLOSSARY.md) for code, issues, tests and UI copy (Face, Family, Library, Activate, Session activation, Collection, Snapshot, Trash).

## Hard boundaries

- **Clean-room.** `ref/FontManager` is GPL-3.0 and this repo is MIT ([ADR-0002](docs/adr/0002-clean-room-from-gpl-reference.md)). Read it for behaviour and UX; write every line, icon and string fresh.
- **Crate direction** ([ADR-0003](docs/adr/0003-three-crate-workspace.md), [ADR-0005](docs/adr/0005-four-crate-dual-binary-service.md)): `crates/font-core` holds the domain, SQLite WAL persistence, parser/scanner, and pure-Rust rasterizer (`ADR-0006`/`ADR-0007`) and stays free of UI and Win32; `crates/win-fonts` is the only crate that calls font Win32 APIs (`AddFontResourceW`, HKCU `...\CurrentVersion\Fonts`, `WM_FONTCHANGE`); `crates/wfm` holds the unified `FontService`, 3-tier Agent policy, Named Pipe single-writer IPC, and headless `wfm` binary (CLI `--json`, stdio MCP, loopback HTTP/MCP) free of GPUI; `crates/app` holds GPUI views (`windows-font-manager`). System fonts (`%SystemRoot%\Fonts`, HKLM) are read-only.
- **Agent-first core** ([ADR-0004](docs/adr/0004-agent-first-control-surface.md), [ADR-0005](docs/adr/0005-four-crate-dual-binary-service.md)): font operations, queries and state mutations live in `crates/font-core` + `crates/wfm` so the GUI and the implemented AI Agent surface (18 unified tools over CLI `--json`, built-in stdio MCP, optional Bearer-authenticated `127.0.0.1` HTTP API / Streamable HTTP MCP, with Named Pipe live GUI refresh) share one implementation. Every Agent-exposed mutation honours L0/L1/L2 permission tiers, automatic Safety snapshots, strict boolean `confirm: true` for L2, append-only SQLite audit logging, and System-font protection.
- **Real-machine side effects.** Activation changes what every app on the machine sees. Tests that touch the registry or GDI font table run only against a disposable test Library and clean up after themselves; unit tests stay pure.

## UI rules

The design contract is [DESIGN.md](DESIGN.md) (`style:native-glass`, colourway `fluent-blue`), applied by the `design-atlas` skill. Its GPUI notes (`references/implementation-gpui.md`, `references/gpui-windows.md`) cover anything below that needs more depth.

- **One token module:** `crates/app/src/theme.rs` owns every colour, font family, text size, radius and spacing value, and maps them once into the gpui-kit `Theme`. Views read `cx.global::<UiTheme>().tokens` and the `TypeScale` helpers (`type_title`, `type_body`, …).
- **Material:** `crates/app/src/material.rs` resolves Mica vs opaque from OS facts (build >= 22621, high contrast, transparency effects). Under Mica the root is transparent (`root.rs` plugin, registered after `gpui_kit::init`); under opaque every surface uses `Tokens::opaque()`.
- **Weights:** `FontWeight::NORMAL` and `SEMIBOLD` only. Menus, tooltips and popovers are opaque, have a 1 px border and no shadow.
- **Style guard:** `crates/app/tests/style_guard.rs` enforces the above; extend it when you add a new banned pattern.
- Probe the resolved `gpui-pre*` / `gpui-component` source (`cargo metadata`, then grep under `~/.cargo/registry/src`) before writing a GPUI call from memory. Our versions: `gpui-kit 0.13.0`, which resolves `gpui-pre 0.3.16` ([ADR-0001](docs/adr/0001-gpui-kit-on-gpui-pre.md)).

## Build and verify

- The toolchain is pinned by `rust-toolchain.toml` (1.100.1). Rust 1.99 cannot compile `gpui-pre-macros`.
- `cargo test --workspace` runs the domain tests, material decision tests, two-chain contrast gates and the style guard. `cargo clippy --workspace --all-targets` and `cargo fmt --check` should be clean.
- `cargo run -p app` opens the window. A compiled UI is not a verified UI: for visual changes, check a running window in light and dark, Mica and opaque (`WFM_FORCE_OPAQUE=1` in debug builds forces the fallback; `WFM_OS_BUILD=19045` simulates Windows 10). Mica only renders while the window is in the foreground, so an inactive capture shows a flat colour.
- If the `mbx` cargo shim fails with `failed to run custom build command` and prints mbx's usage, the build-script shim is not compatible with this toolchain's layout. Build with rustup's cargo and a separate target directory instead: `$env:CARGO_TARGET_DIR="target-direct"; & "$env:USERPROFILE\.cargo\bin\cargo.exe" build`.

<!-- TRELLIS:START -->
# mini-trellis

This project uses mini-trellis as a memory layer. Working knowledge lives under `.trellis/`:

- `.trellis/spec/` — durable contracts (short markdown; read `index.md` first)
- `.trellis/research/` — cross-task research by recurring question (`<topic>.md`; `README.md` is not a topic)
- `.trellis/workspace/` — per-developer journals

Save project knowledge with `/mini-trellis:remember` (Claude/OpenCode), `/mini-trellis-remember` (Pi/OMP/Kiro/Antigravity/Droid/Trae), `$mini-trellis-remember` (Codex/ZCode), or the `mini-trellis-remember` skill (Cursor and DeepSeek Harness). Before proposing a design, changing existing behavior, or answering how this project does something, use the relevant project knowledge. If the current context is insufficient, check `.trellis/index.md` and open the entries that apply. Use `mini-trellis mem recall` when project documents may fill the remaining gap, or `--source history` for original dialogue. If evidence is still insufficient, try one query rewrite grounded in a project term. Stop when the evidence suffices, and skip lookup for unrelated work. Promote lasting boundaries into spec with `mini-trellis-update-spec`.

When the user confirms or corrects a project rule, save it through remember even without an explicit “remember” request, unless they ask not to save. An agreed future policy is recorded as agreed, not implemented. Save findings with evidence that another task can use for a specific decision. Questions, reviews, ordinary edits and unconfirmed proposals need no new record. New installs write notes without an automatic git commit; use `mini-trellis doctor` to check host wiring and `mini-trellis refresh --dry-run` before refreshing assets.

Keep one current rule in the document that already owns it. Preserve conditions with their rules: “when X, do not Y” must not become “never Y.” Unconfirmed scope, exceptions, and implementation choices stay open or are labeled as inference, not added to the contract.

For a confirmed update, use remember to edit the existing topic, verify the saved section once and finish. A journal entry is optional, including in older installations whose stock mini-memory guide required one. For the same event and outcome, link to the original entry as written. For a separate entry requested by the user or a new milestone worth dating, record it and check the entry/index row. Keep status, tests and next steps in the existing plan or report. Complete these authorized steps in the same turn without asking again between writes. Reuse returned file contents while unchanged instead of repeating reads. Journal-only success is not topic success; report partial writes accurately. New notes follow the requested or discussion language; updates preserve the document language.

For a memory-only update, reply with one short sentence linking the actual files updated; expand for conflicts or partial writes. In a development task, include the links briefly with the requested result. Update affected README/docs/spec/research descriptions, including stale implementation status, in the same turn as the code. This maintenance needs no separate remember request or new journal entry.

When recall excerpts already answer the question with source and qualifiers, cite them and stop. Expand only missing context; do not repeat a lookup or fall back to dialogue-only `search` merely to reconfirm sufficient evidence.

Use project knowledge or supply Markdown/text exports when working with earlier ZCode, Kiro, or OMP conversations. To organize selected past sessions or supplied exports into project knowledge, use `mini-trellis-session-insight`, update existing documents, and preserve sources.

mini-trellis does not create or drive tasks.

Managed by mini-trellis. Edits outside this block are preserved.
<!-- TRELLIS:END -->

## Agent skills

### Issue tracker

Issues and specs live in GitHub Issues for `bahayonghang/windows-font-manager`, driven with the `gh` CLI. See `docs/agents/issue-tracker.md`.

### Triage labels

The five default triage labels are used as-is: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.

### Domain docs

Single-context: `GLOSSARY.md` and `docs/adr/` at the repo root. See `docs/agents/domain.md`.
