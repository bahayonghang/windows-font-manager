# SQLite state database with config.json under %LOCALAPPDATA% and opt-in portable mode

Persistent application state—the incremental font parse cache (keyed by path, mtime, and size), curation data (**Favorites**, ratings, **Tags**, **Collections**, notes, manual **License verdicts**), **Snapshots**, and the **Audit log**—lives in a single SQLite database (`state.db`, WAL mode), alongside a human-readable `config.json` and a dedicated `Trash/` directory. The default data root is `%LOCALAPPDATA%\WindowsFontManager\`, with opt-in portable overrides via the `WFM_DATA_DIR` environment variable or a `portable.flag` marker beside the executable.

## Considered Options

- **JSON files in a portable `<exe_dir>\data\` folder** (reference app layout): readable in a text editor and easy to copy as a folder, but serializing thousands of font entries, notes, and audit records on every write scales poorly and complicates concurrent GUI + CLI/MCP access.
- **SQLite with portable `<exe_dir>\data\` as the default**: avoids writing under the user profile, but triggers permission fallbacks when installed under `Program Files` and complicates service discovery across installs.

## Consequences

- `StateDbPool` separates a single serialized writer connection from a pool of concurrent read-only WAL connections (`SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, plus pure read-only cross-process opens for CLI and stdio MCP), while multi-core font parsing and sibling license inspection run outside the writer lock in short batched transactions (with zero SQLite writes on unchanged warm scans).
- Scalar aggregate counts (`status`, `scope_counts`) run directly in SQL and `list_families` / `list_faces` project `cmap_ranges_json`, `scripts_json`, and `opentype_features_json` lazily only when those filters are active, avoiding multi-megabyte JSON deserialization during normal browsing and live search.
- Curation data is keyed by **Family** name so deleting and re-importing a **Font file** preserves user **Tags**, ratings, and notes, while **Snapshots** store exact `FaceId` records (canonical path + face index) so restoring a **Snapshot** never activates duplicate copies of the same font name.
- Portable deployments and isolated tests simply point `WFM_DATA_DIR` (or drop `portable.flag`) without touching real user data.
