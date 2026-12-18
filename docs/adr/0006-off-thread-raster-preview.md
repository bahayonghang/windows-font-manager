# Off-thread pure-Rust font preview rasterization with a bounded LRU cache

Preview lines, **Specimens**, and glyph grids are rasterized off the UI thread with pure-Rust font crates (`read-fonts` / `skrifa` + `swash` / `zeno`, plus `encoding_rs` for legacy GBK/Big5/ShiftJIS `name` tables) through a two-tier bounded cache: a process-wide single-flight 128 MiB raw font-bytes LRU (`FontBytesCache`, keyed by normalized path, `file_size`, and `mtime`) feeding a 64 MiB LRU of GPUI `RenderImage` bitmaps (`PreviewCache`, keyed by exact `FaceId`, text, size, and colour). Font bytes are read once into owned memory via `fs::read` (immediately closing the OS file handle—never `mmap`) and actively evicted by path on **Trash** move or restore so previewed **Library** files never remain locked on Windows. We avoid GPUI's built-in `TextSystem::add_fonts`, which retains full font bytes permanently in `IDWriteInMemoryFontFileLoader` with no unload path and resolves by family name (causing unbounded memory growth and family-name collisions across thousands of uninstalled CJK **Font files** and TTC collections).

## Considered Options

- **Register arbitrary font files via `gpui::TextSystem::add_fonts`**: zero extra rasterizer code, but `gpui-pre-windows 0.3.16` never unloads in-memory font references and collides whenever multiple files share a **Family** name.
- **Custom DirectWrite `IDWriteFontFileLoader` off-screen rasterizer**: matches native Windows ClearType and COLR rendering identically, but introduces heavy COM boilerplate and prevents running rasterization tests outside Win32.

## Consequences

- Memory stays strictly bounded regardless of **Library** size (thousands of CJK **Faces**), and duplicate **Family** names or TTC sub-faces never bleed into each other.
- The exact same UI-free rasterizer powers both GPUI cards/lists/**Specimens** and the AI Agent `render_specimen` PNG export tool.
- Pure-Rust shaping and rasterization may differ subtly from Windows ClearType subpixel hinting on small UI sizes; UI chrome continues to use GPUI's native DirectWrite stack (`Segoe UI Variable` + `Microsoft YaHei UI`).
