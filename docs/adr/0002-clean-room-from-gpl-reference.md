# Re-implement the GPL-3.0 reference app clean-room; this repo stays MIT

The feature set is modelled on `ref/FontManager`, which is licensed GPL-3.0-only, while this repository is MIT. We learn from its behaviour, UX and public facts (Win32 APIs, registry keys, file formats, public font catalogue URLs) and write every line ourselves. Copying or translating its code, icons, screenshots or locale strings would force the whole project under GPL-3.0.

## Consequences

- `ref/` is git-ignored and never vendored, linked or bundled.
- Reviews should reject code whose structure or comments track a reference module line by line, even when the language changed (TypeScript or Rust to Rust).
