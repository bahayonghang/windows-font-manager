# SQLite state database with config.json under %LOCALAPPDATA% and opt-in portable mode

Persistent application state—the incremental font parse cache (keyed by path, mtime, and size), curation data (**Favorites**, ratings, **Tags**, **Collections**, notes, manual **License verdicts**), **Snapshots**, and the **Audit log**—lives in a single SQLite database (`state.db`, WAL mode), alongside a human-readable `config.json` and a dedicated `Trash/` directory. The default data root is `%LOCALAPPDATA%\WindowsFontManager\`, with opt-in portable overrides via the `WFM_DATA_DIR` environment variable or a `portable.flag` marker beside the executable.

## Considered Options

- **JSON files in a portable `<exe_dir>\data\` folder** (reference app layout): readable in a text editor and easy to copy as a folder, but serializing thousands of font entries, notes, and audit records on every write scales poorly and complicates concurrent GUI + CLI/MCP access.
- **SQLite with portable `<exe_dir>\data\` as the default**: avoids writing under the user profile, but triggers permission fallbacks when installed under `Program Files` and complicates service discovery across installs.

## Consequences

- Complex queries (localized-name search, character coverage, script/OpenType filters, **License verdict** counts, and paginated **Audit log** reads) run transactionally without loading huge JSON blobs into memory.
- Curation data is keyed by **Family** name so deleting and re-importing a **Font file** preserves user **Tags**, ratings, and notes, while **Snapshots** store exact `FaceId` records (canonical path + face index) so restoring a **Snapshot** never activates duplicate copies of the same font name.
- Portable deployments and isolated tests simply point `WFM_DATA_DIR` (or drop `portable.flag`) without touching real user data.
