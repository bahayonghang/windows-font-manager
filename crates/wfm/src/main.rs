//! Console CLI for Windows Font Manager (`wfm`, `ADR-0005`).
//!
//! Runs as a Windows console subsystem binary (never linking GPUI) with
//! structured `--json` output and explicit error codes for AI Agents and scripts.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Args, Parser, Subcommand, ValueEnum};
use font_core::activator::ActivationMode;
use font_core::curation::parse_tag_color_key;
use font_core::model::TagColorKey;
use font_core::paths::DataRoot;
use font_core::query::parse_license_verdict_strict;
use font_core::snapshot::SnapshotApplyMode;
use serde::Serialize;
use wfm::{
    CurationSetRequest, FontService, PageParams, QueryArgs, RenderSpecimenRequest, ServiceError,
};
use win_fonts::WinFontsActivator;

#[derive(Debug, Parser)]
#[command(
    name = "wfm",
    about = "Windows Font Manager headless CLI and Agent control surface",
    version
)]
struct Cli {
    /// Override data root directory (takes precedence over WFM_DATA_DIR).
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Command,
}

/// Shared query/filter/sort flags for `list-families` and `list-faces`.
#[derive(Debug, Args)]
struct CliQueryFlags {
    /// Filter by browse scope (`all`, `favorites`, `recent_imports`, `active`, `session_active`, `inactive`, `system`).
    #[arg(long)]
    scope: Option<String>,
    /// Case-insensitive substring search across English family, localized family, and PostScript name.
    #[arg(long)]
    search: Option<String>,
    /// Filter by container format (`ttf`, `otf`, `ttc`, `otc`, `woff`).
    #[arg(long)]
    format: Option<String>,
    /// Keep only variable fonts.
    #[arg(long)]
    variable: bool,
    /// Keep only fonts whose cmap covers EVERY non-whitespace character in this string.
    #[arg(long)]
    contains_chars: Option<String>,
    /// Case-insensitive script filter (e.g. `Latin`, `Han`, `CJK`, `Cyrillic`, `Greek`, `Arabic`).
    #[arg(long)]
    script: Option<String>,
    /// Case-insensitive OpenType feature tag filter (e.g. `liga`, `kern`, `tnum`, `smcp`, `ss01`, `vert`).
    #[arg(long)]
    opentype_feature: Option<String>,
    /// Filter by License verdict (`free`, `free_commercial`, `free_personal`, `paid`, `unknown`).
    #[arg(long)]
    license: Option<String>,
    /// Result sort order (`name_asc`, `name_desc`, `faces_desc`, `recent_desc`, `active_first`).
    #[arg(long)]
    sort: Option<String>,
}

impl From<CliQueryFlags> for QueryArgs {
    fn from(f: CliQueryFlags) -> Self {
        Self {
            scope: f.scope,
            search: f.search,
            format: f.format,
            variable: f.variable,
            contains_chars: f.contains_chars,
            script: f.script,
            opentype_feature: f.opentype_feature,
            license: f.license,
            sort: f.sort,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Show data root status and font counts.
    Status {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run an incremental font scan across configured directories.
    Scan {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// List indexed font Families (paginated, slim projection with license coverage).
    ListFamilies {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
        /// Page size (default 50, max 200).
        #[arg(long)]
        limit: Option<usize>,
        /// Zero-based pagination offset.
        #[arg(long)]
        offset: Option<usize>,
        #[command(flatten)]
        query: CliQueryFlags,
    },
    /// List indexed font Faces (paginated, slim projection with license coverage).
    ListFaces {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
        /// Page size (default 50, max 200).
        #[arg(long)]
        limit: Option<usize>,
        /// Zero-based pagination offset.
        #[arg(long)]
        offset: Option<usize>,
        /// Filter to faces belonging to a specific Family name.
        #[arg(long)]
        family: Option<String>,
        #[command(flatten)]
        query: CliQueryFlags,
    },
    /// Set or clear a manual License verdict override for a Family.
    SetLicense {
        /// Target Family name.
        #[arg(long)]
        family: String,
        /// Manual verdict (`free_commercial`, `free_personal`, `paid`, `unknown`).
        #[arg(long)]
        verdict: Option<String>,
        /// Optional human-readable reason for the manual override.
        #[arg(long)]
        reason: Option<String>,
        /// Clear the manual override and revert to the automatic verdict.
        #[arg(long)]
        clear: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Activate one or more font Families or font file paths in place.
    Activate {
        /// Target Family names or font file paths.
        #[arg(required = true)]
        targets: Vec<String>,
        /// Activate for the current session only (no HKCU registry writes).
        #[arg(long)]
        session: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Deactivate one or more font Families or font file paths without deleting files.
    Deactivate {
        /// Target Family names or font file paths.
        #[arg(required = true)]
        targets: Vec<String>,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect (and optionally repair) duplicate, orphan-numbered, or broken HKCU font entries.
    RepairRegistry {
        /// Apply the repair plan after writing a timestamped JSON backup (defaults to dry-run).
        #[arg(long)]
        apply: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Render a PNG Specimen image for a Face (by family name or exact font file path).
    RenderSpecimen {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
        /// Target indexed Family name.
        #[arg(long)]
        family: Option<String>,
        /// Direct path to a Font file (`.ttf`, `.otf`, `.ttc`, `.otc`, `.woff`).
        #[arg(long)]
        face_path: Option<PathBuf>,
        /// Sub-face index inside a collection (default 0).
        #[arg(long)]
        face_index: Option<u32>,
        /// Preview text to render (defaults to a script-appropriate pangram).
        #[arg(long)]
        text: Option<String>,
        /// Font size in pixels (`8..=256`, default `36`).
        #[arg(long, alias = "size-px", default_value_t = 36.0)]
        size: f32,
        /// Surface palette (`light`, `dark`, or `oled`).
        #[arg(long, default_value = "light")]
        theme: String,
        /// Output PNG path (defaults to `<data_root>/previews/<hash>.png`).
        #[arg(long, alias = "output-path")]
        output: Option<PathBuf>,
        /// Include base64-encoded PNG bytes in the JSON result.
        #[arg(long)]
        include_base64: bool,
    },
    /// Import font files, recursive folders, or .zip archives into the active Library (never auto-activates).
    Import {
        /// One or more font files, folders, or .zip archives.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage the application's independent Trash (move, list, restore, or permanently delete).
    Trash {
        /// Move target Family names or font file paths into Trash (deactivates first; refuses System fonts).
        #[arg(
            long = "move",
            value_name = "TARGET",
            num_args = 1..,
            conflicts_with_all = ["restore", "list", "delete"]
        )]
        move_targets: Option<Vec<String>>,
        /// Restore one or more Trash items by ID.
        #[arg(
            long,
            value_name = "ID",
            num_args = 1..,
            conflicts_with_all = ["move_targets", "list", "delete"]
        )]
        restore: Option<Vec<String>>,
        /// Permanently delete one or more Trash items by ID.
        #[arg(
            long,
            value_name = "ID",
            num_args = 1..,
            conflicts_with_all = ["move_targets", "restore", "list"]
        )]
        delete: Option<Vec<String>>,
        /// List items currently in Trash.
        #[arg(long, conflicts_with_all = ["move_targets", "restore", "delete"])]
        list: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Permanently delete all files from the application's independent Trash.
    EmptyTrash {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Manage configured local font Libraries (list, add, switch, remove).
    Library {
        /// Output structured JSON.
        #[arg(long, global = true)]
        json: bool,
        #[command(subcommand)]
        action: LibraryAction,
    },
    /// Manage family-keyed curation (favorites, ratings, notes, tags, collections).
    Curation {
        #[command(subcommand)]
        action: CurationCommand,
    },
    /// Manage and activate font Collections (switch or merge).
    Collection {
        #[command(subcommand)]
        action: CollectionCommand,
    },
    /// Manage exact-FaceId Snapshots (take, apply, list, delete, import/export).
    Snapshot {
        #[command(subcommand)]
        action: SnapshotCommand,
    },
}

#[derive(Debug, Subcommand)]
enum LibraryAction {
    /// List configured local Libraries and the active selection.
    List,
    /// Register a new local Library directory.
    Add {
        /// Display name for the Library.
        name: String,
        /// Directory path for the Library.
        path: PathBuf,
    },
    /// Switch the active Library by ID and immediately rescan.
    Switch {
        /// ID of the Library to make active.
        id: String,
    },
    /// Detach a Library from configuration without deleting files on disk.
    Remove {
        /// ID of the Library to detach.
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum CurationCommand {
    /// List curation summary (slim by default; pass --full to expand tags, collections, and notes).
    List {
        /// Expand tags, collections, and notes.
        #[arg(long)]
        full: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Update favorite, rating (0..=5), note, tags, or collection memberships for a Family.
    Set(Box<CurationSetArgs>),
}

#[derive(Debug, Args)]
struct CurationSetArgs {
    /// Target Family name.
    #[arg(long)]
    family: Option<String>,
    /// Set favorite flag (`true` or `false`).
    #[arg(long)]
    favorite: Option<bool>,
    /// Set star rating (`1..=5`, or `0` to clear rating without clearing favorite).
    #[arg(long)]
    rating: Option<u8>,
    /// Set note text (empty string clears the note).
    #[arg(long)]
    note: Option<String>,
    /// Create a new Tag with `--color <key>` (semantic color key, never raw hex).
    #[arg(long)]
    create_tag: Option<String>,
    /// Semantic Tag color key (`blue`, `green`, `amber`, `red`, `purple`, `gray`).
    #[arg(long)]
    color: Option<String>,
    /// Attach an existing Tag to `--family`.
    #[arg(long = "add-tag")]
    add_tags: Vec<String>,
    /// Detach a Tag from `--family`.
    #[arg(long = "remove-tag")]
    remove_tags: Vec<String>,
    /// Create a new Collection.
    #[arg(long = "create-collection")]
    create_collections: Vec<String>,
    /// Add `--family` to a Collection.
    #[arg(long = "add-collection")]
    add_collections: Vec<String>,
    /// Remove `--family` from a Collection.
    #[arg(long = "remove-collection")]
    remove_collections: Vec<String>,
    /// Output structured JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum CollectionCommand {
    /// Switch active library fonts to match this Collection (captures automatic Safety snapshot first).
    Switch {
        /// Collection name.
        name: String,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Merge this Collection into currently active fonts without deactivating others.
    Merge {
        /// Collection name.
        name: String,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// List all Collections.
    List {
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Create a new Collection.
    Create {
        /// Collection name.
        name: String,
        /// Optional description.
        #[arg(long)]
        description: Option<String>,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Rename an existing Collection.
    Rename {
        /// Current collection name.
        name: String,
        /// New collection name.
        new_name: String,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Delete a Collection.
    Delete {
        /// Collection name.
        name: String,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliSnapshotMode {
    Switch,
    Merge,
}

impl From<CliSnapshotMode> for SnapshotApplyMode {
    fn from(m: CliSnapshotMode) -> Self {
        match m {
            CliSnapshotMode::Switch => SnapshotApplyMode::Switch,
            CliSnapshotMode::Merge => SnapshotApplyMode::Merge,
        }
    }
}

#[derive(Debug, Subcommand)]
enum SnapshotCommand {
    /// List stored Snapshots (slim by default; pass --full to include exact FaceId entries).
    List {
        /// Include exact FaceId entries for every snapshot.
        #[arg(long)]
        full: bool,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Capture a full (currently active non-system faces) or partial (`--families`) Snapshot.
    Take {
        /// Snapshot name (overwrites if existing, reporting previous_summary).
        name: String,
        /// Optional comma-separated list of Family names for a partial snapshot.
        #[arg(long, value_delimiter = ',')]
        families: Option<Vec<String>>,
        /// Optional human-readable description.
        #[arg(long)]
        description: Option<String>,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Apply a Snapshot by exact FaceId (`switch` captures Safety snapshot if deactivating).
    Apply {
        /// Snapshot name.
        name: String,
        /// Apply mode (`switch` or `merge`, defaults to `switch`).
        #[arg(long, value_enum, default_value_t = CliSnapshotMode::Switch)]
        mode: CliSnapshotMode,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Delete a Snapshot by name.
    Delete {
        /// Snapshot name.
        name: String,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export a Snapshot to a JSON file.
    Export {
        /// Snapshot name.
        name: String,
        /// Destination JSON file path.
        path: PathBuf,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
    /// Import a Snapshot from a JSON file.
    Import {
        /// Source JSON file path.
        path: PathBuf,
        /// Output structured JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Serialize)]
struct ErrorEnvelope<'a> {
    ok: bool,
    timestamp: String,
    error: ErrorDetail<'a>,
}

#[derive(Debug, Serialize)]
struct ErrorDetail<'a> {
    code: &'a str,
    message: String,
}

fn open_service(data_dir: Option<PathBuf>) -> Result<FontService, ServiceError> {
    match data_dir {
        Some(dir) => FontService::open_with_activator(
            DataRoot::new(dir, true),
            None,
            Arc::new(WinFontsActivator::new()),
        ),
        None => FontService::open_default(),
    }
}

fn run(cli: Cli) -> Result<(), (bool, ServiceError)> {
    let want_json = match &cli.command {
        Command::Status { json }
        | Command::Scan { json }
        | Command::ListFamilies { json, .. }
        | Command::ListFaces { json, .. }
        | Command::SetLicense { json, .. }
        | Command::Activate { json, .. }
        | Command::Deactivate { json, .. }
        | Command::RepairRegistry { json, .. }
        | Command::RenderSpecimen { json, .. }
        | Command::Import { json, .. }
        | Command::Trash { json, .. }
        | Command::EmptyTrash { json }
        | Command::Library { json, .. } => *json,
        Command::Curation { action } => match action {
            CurationCommand::List { json, .. } => *json,
            CurationCommand::Set(args) => args.json,
        },
        Command::Collection { action } => match action {
            CollectionCommand::Switch { json, .. }
            | CollectionCommand::Merge { json, .. }
            | CollectionCommand::List { json }
            | CollectionCommand::Create { json, .. }
            | CollectionCommand::Rename { json, .. }
            | CollectionCommand::Delete { json, .. } => *json,
        },
        Command::Snapshot { action } => match action {
            SnapshotCommand::List { json, .. }
            | SnapshotCommand::Take { json, .. }
            | SnapshotCommand::Apply { json, .. }
            | SnapshotCommand::Delete { json, .. }
            | SnapshotCommand::Export { json, .. }
            | SnapshotCommand::Import { json, .. } => *json,
        },
    };

    let service = open_service(cli.data_dir).map_err(|e| (want_json, e))?;

    match cli.command {
        Command::Status { json } => {
            let status = service.status().map_err(|e| (json, e))?;
            if json {
                print_json(&status);
            } else {
                println!(
                    "Data root: {} (portable: {})\nFamilies: {} (active: {}, inactive: {}, system: {}, favorites: {})\nFaces: {} across {} files (trash: {})",
                    status.data_root.display(),
                    status.portable,
                    status.total_families,
                    status.active_families,
                    status.inactive_families,
                    status.system_families,
                    status.favorite_families,
                    status.total_faces,
                    status.total_files,
                    status.trash_count
                );
            }
        }
        Command::Scan { json } => {
            let report = service.scan().map_err(|e| (json, e))?;
            if json {
                print_json(&report);
            } else {
                println!(
                    "Scanned {} files ({} parsed, {} cached, {} removed, {} errors) -> {} faces in {} families ({} ms)",
                    report.total_files,
                    report.parsed_files,
                    report.cached_files,
                    report.removed_files,
                    report.errors.len(),
                    report.total_faces,
                    report.total_families,
                    report.duration_ms
                );
            }
        }
        Command::ListFamilies {
            json,
            limit,
            offset,
            query,
        } => {
            let filter = QueryArgs::from(query)
                .into_family_filter()
                .map_err(|e| (json, e))?;
            let page = service
                .list_families(&filter, PageParams::new(limit, offset))
                .map_err(|e| (json, e))?;
            if json {
                print_json(&page);
            } else {
                for fam in &page.items {
                    match &fam.localized_family {
                        Some(loc) => println!(
                            "{} ({}) - {} faces [{}]",
                            fam.family,
                            loc,
                            fam.face_count,
                            fam.license_verdict.as_str()
                        ),
                        None => println!(
                            "{} - {} faces [{}]",
                            fam.family,
                            fam.face_count,
                            fam.license_verdict.as_str()
                        ),
                    }
                }
                println!(
                    "Showing {}/{} families (offset {}, has_more={}, license coverage: {}/{} classified)",
                    page.items.len(),
                    page.total,
                    page.offset,
                    page.has_more,
                    page.coverage.classified,
                    page.coverage.faces
                );
            }
        }
        Command::ListFaces {
            json,
            limit,
            offset,
            family,
            query,
        } => {
            let filter = QueryArgs::from(query)
                .into_face_filter(family)
                .map_err(|e| (json, e))?;
            let page = service
                .list_faces(&filter, PageParams::new(limit, offset))
                .map_err(|e| (json, e))?;
            if json {
                print_json(&page);
            } else {
                for face in &page.items {
                    println!(
                        "{} [{}] ({}, weight={}, variable={})",
                        face.family,
                        face.style,
                        face.format.label(),
                        face.weight_class,
                        face.is_variable
                    );
                }
                println!(
                    "Showing {}/{} faces (offset {}, has_more={}, license coverage: {}/{} classified)",
                    page.items.len(),
                    page.total,
                    page.offset,
                    page.has_more,
                    page.coverage.classified,
                    page.coverage.faces
                );
            }
        }
        Command::SetLicense {
            family,
            verdict,
            reason,
            clear,
            json,
        } => {
            let parsed_verdict = if clear {
                None
            } else {
                let raw = verdict.ok_or_else(|| {
                    (
                        json,
                        ServiceError::InvalidTarget(
                            "provide --verdict <free_commercial|free_personal|paid|unknown> or --clear"
                                .into(),
                        ),
                    )
                })?;
                Some(
                    parse_license_verdict_strict(&raw)
                        .map_err(|e| (json, ServiceError::from(e)))?,
                )
            };
            let assessment = service
                .set_license_override(&family, parsed_verdict, reason)
                .map_err(|e| (json, e))?;
            if json {
                print_json(&assessment);
            } else {
                println!(
                    "{}: {} ({}) - {}",
                    family,
                    assessment.verdict.as_str(),
                    assessment.source.as_str(),
                    assessment.evidence
                );
            }
        }
        Command::Activate {
            targets,
            session,
            json,
        } => {
            let mode = if session {
                ActivationMode::Session
            } else {
                ActivationMode::Persistent
            };
            let result = service
                .activate_fonts(&targets, mode)
                .map_err(|e| (json, e))?;
            if json {
                print_json(&result);
            } else {
                println!(
                    "Activate (changed={}): {} activated, {} already active, {} skipped (system), {} errors",
                    result.changed,
                    result.activated.len(),
                    result.already_active.len(),
                    result.skipped_system.len(),
                    result.errors.len()
                );
            }
        }
        Command::Deactivate { targets, json } => {
            let result = service.deactivate_fonts(&targets).map_err(|e| (json, e))?;
            if json {
                print_json(&result);
            } else {
                println!(
                    "Deactivate (changed={}): {} deactivated, {} already inactive, {} skipped (system), {} compacted, {} errors",
                    result.changed,
                    result.deactivated.len(),
                    result.already_inactive.len(),
                    result.skipped_system.len(),
                    result.compacted_entries.len(),
                    result.errors.len()
                );
            }
        }
        Command::RepairRegistry { apply, json } => {
            let dry_run = !apply;
            let report = service.repair_registry(dry_run).map_err(|e| (json, e))?;
            if json {
                print_json(&report);
            } else {
                println!(
                    "Repair registry (dry_run={}): {} planned actions, {} applied",
                    report.dry_run,
                    report.actions.len(),
                    report.applied_count
                );
                if let Some(ref backup) = report.backup_path {
                    println!("Backup written to: {}", backup.display());
                }
                for action in &report.actions {
                    match &action.new_value_name {
                        Some(new_name) => println!(
                            "  [{:?}] '{}' -> '{}' ({})",
                            action.kind, action.value_name, new_name, action.reason
                        ),
                        None => println!(
                            "  [{:?}] '{}' ({})",
                            action.kind, action.value_name, action.reason
                        ),
                    }
                }
            }
        }
        Command::RenderSpecimen {
            json,
            family,
            face_path,
            face_index,
            text,
            size,
            theme,
            output,
            include_base64,
        } => {
            let req = RenderSpecimenRequest {
                family,
                face_path,
                face_index,
                text,
                size_px: size,
                theme,
                output_path: output,
                include_base64,
            };
            let res = service.render_specimen(&req).map_err(|e| (json, e))?;
            if json {
                print_json(&res);
            } else {
                println!(
                    "Rendered specimen: {} ({}x{}) [{} / {}]",
                    res.path.display(),
                    res.width,
                    res.height,
                    res.family,
                    res.style
                );
                if !res.missing_chars.is_empty() {
                    println!("{}", res.coverage_note);
                }
            }
        }
        Command::Import { paths, json } => {
            let res = service.import_fonts(&paths).map_err(|e| (json, e))?;
            if json {
                print_json(&res);
            } else {
                println!(
                    "Imported into Library '{}' ({}): {} imported, {} skipped, {} duplicates, {} errors",
                    res.library_id,
                    res.library_path.display(),
                    res.report.imported.len(),
                    res.report.skipped.len(),
                    res.report.duplicates.len(),
                    res.report.errors.len()
                );
            }
        }
        Command::Trash {
            move_targets,
            restore,
            delete,
            list,
            json,
        } => {
            if let Some(targets) = move_targets {
                let res = service.move_to_trash(&targets).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Moved {} file(s) to Trash ({} deactivated, {} skipped system, {} errors)",
                        res.moved.len(),
                        res.deactivated_count,
                        res.skipped_system.len(),
                        res.errors.len()
                    );
                }
            } else if let Some(ids) = restore {
                let res = service.restore_from_trash(&ids).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Restored {} file(s) from Trash ({} errors)",
                        res.restored.len(),
                        res.errors.len()
                    );
                }
            } else if let Some(ids) = delete {
                let res = service
                    .delete_from_trash_permanently(&ids)
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Permanently deleted {} file(s) from Trash ({} bytes freed)",
                        res.removed_count, res.freed_bytes
                    );
                }
            } else if list {
                let items = service.list_trash().map_err(|e| (json, e))?;
                if json {
                    print_json(&items);
                } else if items.is_empty() {
                    println!("Trash is empty.");
                } else {
                    for item in &items {
                        println!(
                            "{} | {} [{}] | {} bytes | {}",
                            item.id,
                            item.family_name,
                            item.style_name,
                            item.file_size,
                            item.original_path.display()
                        );
                    }
                }
            } else {
                return Err((
                    json,
                    ServiceError::InvalidTarget(
                        "specify one of --list, --move <targets...>, --restore <ids...>, or --delete <ids...>"
                            .into(),
                    ),
                ));
            }
        }
        Command::EmptyTrash { json } => {
            let res = service.empty_trash().map_err(|e| (json, e))?;
            if json {
                print_json(&res);
            } else {
                println!(
                    "Emptied Trash: {} file(s) permanently deleted ({} bytes freed)",
                    res.removed_count, res.freed_bytes
                );
            }
        }
        Command::Library { json, action } => match action {
            LibraryAction::List => {
                let res = service.list_libraries().map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    for lib in &res.libraries {
                        let marker = if lib.active { "*" } else { " " };
                        println!(
                            "{marker} [{}] {} -> {}",
                            lib.id,
                            lib.name,
                            lib.path.display()
                        );
                    }
                }
            }
            LibraryAction::Add { name, path } => {
                let lib = service.add_library(&name, path).map_err(|e| (json, e))?;
                if json {
                    print_json(&lib);
                } else {
                    println!(
                        "Added Library [{}] {} -> {}",
                        lib.id,
                        lib.name,
                        lib.path.display()
                    );
                }
            }
            LibraryAction::Switch { id } => {
                let res = service.set_active_library(&id).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Switched active Library to [{}] {} ({} families indexed)",
                        res.active_library.id, res.active_library.name, res.scan.total_families
                    );
                }
            }
            LibraryAction::Remove { id } => {
                let res = service.remove_library(&id).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Detached Library [{}] {} (disk files untouched)",
                        res.removed.id, res.removed.name
                    );
                }
            }
        },
        Command::Curation { action } => match action {
            CurationCommand::List { full, json } => {
                let res = service.list_curation(full).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Curation (slim={}): {} favorites, {} rated, {} tags, {} collections, {} notes",
                        res.slim,
                        res.favorites_count,
                        res.rated_count,
                        res.tags_count,
                        res.collections_count,
                        res.notes_count
                    );
                }
            }
            CurationCommand::Set(args) => {
                let CurationSetArgs {
                    family,
                    favorite,
                    rating,
                    note,
                    create_tag,
                    color,
                    add_tags,
                    remove_tags,
                    create_collections,
                    add_collections,
                    remove_collections,
                    json,
                } = *args;
                let mut create_tags = Vec::new();
                if let Some(tag_name) = create_tag {
                    let color_key = match color {
                        Some(raw) => parse_tag_color_key(&raw)
                            .map_err(|e| (json, ServiceError::Curation(e)))?,
                        None => TagColorKey::Blue,
                    };
                    create_tags.push((tag_name, color_key));
                }
                let req = CurationSetRequest {
                    family,
                    favorite,
                    rating,
                    note,
                    create_tags,
                    add_tags,
                    remove_tags,
                    create_collections,
                    add_collections,
                    remove_collections,
                };
                let res = service.set_curation(&req).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else if let Some(ref fam) = res.family {
                    println!(
                        "Updated curation for '{}': favorite={}, rating={}, tags=[{}], collections=[{}]",
                        fam.family,
                        fam.favorite,
                        fam.rating,
                        fam.tags.join(", "),
                        fam.collections.join(", ")
                    );
                } else {
                    println!(
                        "Updated curation: created {} tags, {} collections",
                        res.created_tags.len(),
                        res.created_collections.len()
                    );
                }
            }
        },
        Command::Collection { action } => match action {
            CollectionCommand::Switch { name, json } => {
                let res = service.switch_collection(&name).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Switched to collection '{}': {} activated, {} deactivated, safety_snapshot={:?}",
                        res.collection,
                        res.activated.len(),
                        res.deactivated.len(),
                        res.safety_snapshot
                    );
                }
            }
            CollectionCommand::Merge { name, json } => {
                let res = service.merge_collection(&name).map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Merged collection '{}': {} activated, {} already active",
                        res.collection,
                        res.activated.len(),
                        res.already_active.len()
                    );
                }
            }
            CollectionCommand::List { json } => {
                let cols = service.list_collections().map_err(|e| (json, e))?;
                if json {
                    print_json(&cols);
                } else {
                    for col in &cols {
                        println!("{} ({} families)", col.name, col.families.len());
                    }
                }
            }
            CollectionCommand::Create {
                name,
                description,
                json,
            } => {
                let col = service
                    .create_collection(&name, description.as_deref())
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&col);
                } else {
                    println!("Created collection '{}'", col.name);
                }
            }
            CollectionCommand::Rename {
                name,
                new_name,
                json,
            } => {
                let col = service
                    .rename_collection(&name, &new_name)
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&col);
                } else {
                    println!("Renamed collection to '{}'", col.name);
                }
            }
            CollectionCommand::Delete { name, json } => {
                service.delete_collection(&name).map_err(|e| (json, e))?;
                if json {
                    print_json(&serde_json::json!({ "deleted": name }));
                } else {
                    println!("Deleted collection '{name}'");
                }
            }
        },
        Command::Snapshot { action } => match action {
            SnapshotCommand::List { full, json } => {
                let list = service.list_snapshots(full).map_err(|e| (json, e))?;
                if json {
                    print_json(&list);
                } else {
                    println!("Snapshots ({} total, slim={}):", list.total, list.slim);
                    for snap in &list.snapshots {
                        println!(
                            "  {} ({} faces, safety={}, created={})",
                            snap.name, snap.face_count, snap.is_safety, snap.created_at
                        );
                    }
                }
            }
            SnapshotCommand::Take {
                name,
                families,
                description,
                json,
            } => {
                let res = service
                    .take_snapshot(&name, families.as_deref(), description.as_deref())
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Captured snapshot '{}' ({} faces, overwritten={})",
                        res.snapshot.name, res.snapshot.face_count, res.overwritten
                    );
                }
            }
            SnapshotCommand::Apply { name, mode, json } => {
                let res = service
                    .apply_snapshot(&name, mode.into())
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&res);
                } else {
                    println!(
                        "Applied snapshot '{}' ({}): {} activated, {} deactivated, {} missing, safety_snapshot={:?}",
                        res.snapshot,
                        res.mode.as_str(),
                        res.activated.len(),
                        res.deactivated.len(),
                        res.missing_files.len(),
                        res.safety_snapshot
                    );
                }
            }
            SnapshotCommand::Delete { name, json } => {
                let deleted = service.delete_snapshot(&name).map_err(|e| (json, e))?;
                if json {
                    print_json(&deleted);
                } else {
                    println!(
                        "Deleted snapshot '{}' ({} faces)",
                        deleted.name, deleted.face_count
                    );
                }
            }
            SnapshotCommand::Export { name, path, json } => {
                let exported = service
                    .export_snapshot_json(&name, &path)
                    .map_err(|e| (json, e))?;
                if json {
                    print_json(&serde_json::json!({
                        "snapshot": exported,
                        "path": path,
                    }));
                } else {
                    println!(
                        "Exported snapshot '{}' ({} faces) to {}",
                        exported.name,
                        exported.face_count,
                        path.display()
                    );
                }
            }
            SnapshotCommand::Import { path, json } => {
                let imported = service.import_snapshot_json(&path).map_err(|e| (json, e))?;
                if json {
                    print_json(&imported);
                } else {
                    println!(
                        "Imported snapshot '{}' ({} faces, overwritten={})",
                        imported.snapshot.name, imported.snapshot.face_count, imported.overwritten
                    );
                }
            }
        },
    }

    Ok(())
}

fn print_json<T: Serialize>(value: &T) {
    let serialized = serde_json::to_string_pretty(value).expect("serialize JSON output");
    println!("{serialized}");
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err((want_json, err)) => {
            if want_json {
                let envelope = ErrorEnvelope {
                    ok: false,
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    error: ErrorDetail {
                        code: err.code(),
                        message: err.to_string(),
                    },
                };
                let serialized =
                    serde_json::to_string_pretty(&envelope).expect("serialize JSON error");
                eprintln!("{serialized}");
            } else {
                eprintln!("error [{}]: {err}", err.code());
            }
            ExitCode::FAILURE
        }
    }
}
