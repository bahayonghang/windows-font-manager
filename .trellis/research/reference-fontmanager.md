# Reference app: ref/FontManager (v2.9.3)

**Question this answers:** which features, Windows mechanisms and UX patterns should the Rust + GPUI rewrite reproduce, in what order, and what must be re-designed instead of ported?

**Scope:** `ref/FontManager` (Tauri 2 + React 19 + Rust, GPL-3.0-only, by IIEOzo), analysed 2026-12-10 from source and screenshots. The python runtime under `src-tauri/resources/` was excluded (vendored stdlib, plugins only). Licence consequence: clean-room only, see [ADR-0002](../../docs/adr/0002-clean-room-from-gpl-reference.md).

## Conclusion

The core is small and fully Windows-native: scan three places, parse names, group into families, and activate in place via GDI + the per-user font registry. Everything around it (plugins, HTTP API, MCP, Plugin Center, Adobe/Corel/Affinity bridges, a custom installer UI) is large and orthogonal. Build the core first; the hardest new problem in GPUI is **previewing thousands of arbitrary font files**, which the reference solved with WebView `FontFace` plus a 95 KB font-repair module that a native renderer does not need.

## Windows mechanisms (public facts, re-implement independently)

| Concern | Mechanism |
| --- | --- |
| Discovery | `%SystemRoot%\Fonts` (system), `%LOCALAPPDATA%\Microsoft\Windows\Fonts` (per-user), library folders, extra folders; recursive walk; parse cache keyed by path + mtime + size |
| Activate | `AddFontResourceW(path)`, then a `REG_SZ` value `"<Face name> (TrueType)" -> <full path>` under `HKCU\Software\Microsoft\Windows NT\CurrentVersion\Fonts`, then `WM_FONTCHANGE` broadcast (`SendNotifyMessageW(HWND_BROADCAST, …)`) once per batch |
| Deactivate | delete the HKCU value, `RemoveFontResourceW(path)` (repeat until it returns false: GDI keeps a load count) |
| Session activation | `AddFontResourceW` only, no registry value, reverted on exit |
| Protection | HKLM values are read-only for a non-admin process; faces under `%SystemRoot%\Fonts` are never toggled |
| Startup reconcile | re-load HKCU entries that point outside the Windows fonts dir, because GDI does not reload them for an already-running session |
| Library files | stay where they are; the registry points at the full path (no copy into the Windows fonts dir) |

## Feature inventory → proposed priority for this repo

**P0 (first usable build)**
- scan system / user / library folders, parse cache, TTC faces, localized names (incl. legacy-codepage name tables)
- family grouping
- activate / deactivate with batching and one broadcast; System fonts protected; persisted ledger and restore on launch
- keep all scan / activation / curation services UI-free so GUI and AI Agent surfaces share one core ([ADR-0004](../../docs/adr/0004-agent-first-control-surface.md))
- import folder / files / ZIP into a Library (copy), drag-and-drop
- card (grid) and list views with live Preview text and size slider; virtualised
- search by name and localized name; filters (active, inactive, system, format, variable); sorts
- detail panel: waterfall Specimen, metadata, faces, glyph grid
- Trash (own folder, restore, delete forever), Favorites
- JSON persistence under a data root; light / dark

**P1:** AI Agent invocation & management (native Rust CLI with `--json` output, built-in MCP server over stdio, optional `127.0.0.1` token-authenticated local API with read-only / reversible / dangerous permission tiers, audit log & live UI sync — replacing the reference's Node `mcp/index.mjs` wrapper with zero external runtime); Collections (switch / merge), Tags, notes, ratings; Snapshots (including Agent pre-change rollback); Session activation; Specimen view; compare 2–4 families; contains-character, script and OpenType-feature filters; command palette (Ctrl+K), shortcuts, context menus; folder watcher; up to 3 Libraries; tray, close-to-tray, autostart, single instance; simple licence verdict; zh-CN + en.

**P2:** online catalogue (Fontsource API `api.fontsource.org/v1/fonts` + `google/fonts` raw files with jsDelivr mirrors); QuickBar docked mini-window with global hotkey; variable-axis sliders; derived tags and geometric classification; dedupe against system fonts; library packs and file associations; update check.

**Skip / defer:** plugin runtimes and Plugin Center, Adobe/Corel COM bridges, Affinity MCP client, sounds, custom-drawn installer, window morph animations.

## UX patterns worth keeping

- Title bar: app name left; rescan, import, settings, window controls right.
- Sidebar: Browse (all, favorites, recent imports, active, session-active, inactive, system), Collections, Snapshots, Tags; Trash pinned at the bottom.
- Toolbar: search, Preview text field, size slider with px readout, filter popover, sort, compare, view switch (cards / list / specimen).
- Rows show format badge, family in its own face, style count, licence chip, star, and an activation toggle or a lock badge for System fonts.
- Keyboard: Ctrl+K palette, `/` search, arrows / Home / End, Shift and Ctrl selection, Space toggles activation, F favourite, C compare, Del / Shift+Del, Ctrl+wheel zoom.

## Open questions (need a decision, likely an ADR)

1. **Preview rendering in GPUI.** GPUI's text system resolves fonts by family name, and `add_fonts` loads bytes into one collection with no unload and collisions when files share a family/style name. Options: (a) register per-face fonts with GPUI and accept the limits; (b) rasterise preview lines off-thread (e.g. `skrifa` + `swash`/`zeno`) into cached images painted by GPUI; (c) a DirectWrite custom font-file loader per face. Needs a spike measuring 2,000+ families, TTC, CJK, variable faces and memory.
2. **Data root location**: next to the executable (portable) or `%LOCALAPPDATA%`.
3. **Parser crate**: `ttf-parser` (reference choice, read-only, small) vs `skrifa`/`read-fonts` (also gives outlines for (1)(b)).
4. **Live GUI + Agent single-writer coordination**: when an AI Agent runs CLI/MCP mutations while the GPUI window is open, should mutations forward to the running instance over loopback IPC/named pipe, or coordinate via file locks + watcher refresh?

## Sources

Paths relative to `ref/FontManager`: `README.md`, `src-tauri/Cargo.toml`, `src-tauri/src/{activation,registry,scanner,parser,fontcache,installer,store,font_types,preview_font,watcher}.rs`, `src-tauri/src/online/*`, `src/components/{TopBar,Sidebar,DetailPanel,QuickBar,SpecimenView,CommandPalette,ShortcutsOverlay}.tsx`, screenshots `main.png`, `detail.png`, `quickbar.png`, `settings.png`, `view-specimen.png`, `online.png`. Analysis transcript: subagent report of 2026-12-10.
