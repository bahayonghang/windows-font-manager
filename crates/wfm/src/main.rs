//! Console CLI for Windows Font Manager (`wfm`, `ADR-0005`).
//!
//! Runs as a Windows console subsystem binary (never linking GPUI) with
//! structured `--json` output and explicit error codes for AI Agents and scripts.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use clap::{Parser, Subcommand, ValueEnum};
use font_core::activator::ActivationMode;
use font_core::db::{FaceFilter, FamilyFilter, FamilyScope};
use font_core::paths::DataRoot;
use serde::Serialize;
use wfm::{FontService, PageParams, RenderSpecimenRequest, ServiceError};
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
    /// List indexed font Families (paginated, slim projection by default).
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
        /// Filter by browse scope.
        #[arg(long, value_enum, default_value_t = CliScope::All)]
        scope: CliScope,
        /// Case-insensitive family name substring filter.
        #[arg(long)]
        search: Option<String>,
    },
    /// List indexed font Faces (paginated, slim projection by default).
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
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliScope {
    All,
    Active,
    Inactive,
    System,
    Favorites,
}

impl From<CliScope> for FamilyScope {
    fn from(s: CliScope) -> Self {
        match s {
            CliScope::All => FamilyScope::All,
            CliScope::Active => FamilyScope::Active,
            CliScope::Inactive => FamilyScope::Inactive,
            CliScope::System => FamilyScope::System,
            CliScope::Favorites => FamilyScope::Favorites,
        }
    }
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
        | Command::Activate { json, .. }
        | Command::Deactivate { json, .. }
        | Command::RepairRegistry { json, .. }
        | Command::RenderSpecimen { json, .. } => *json,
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
            scope,
            search,
        } => {
            let filter = FamilyFilter {
                scope: scope.into(),
                search,
            };
            let page = service
                .list_families(&filter, PageParams::new(limit, offset))
                .map_err(|e| (json, e))?;
            if json {
                print_json(&page);
            } else {
                for fam in &page.items {
                    match &fam.localized_family {
                        Some(loc) => {
                            println!("{} ({}) - {} faces", fam.family, loc, fam.face_count)
                        }
                        None => println!("{} - {} faces", fam.family, fam.face_count),
                    }
                }
                println!(
                    "Showing {}/{} families (offset {}, has_more={})",
                    page.items.len(),
                    page.total,
                    page.offset,
                    page.has_more
                );
            }
        }
        Command::ListFaces {
            json,
            limit,
            offset,
            family,
        } => {
            let filter = FaceFilter {
                family,
                ..Default::default()
            };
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
                    "Showing {}/{} faces (offset {}, has_more={})",
                    page.items.len(),
                    page.total,
                    page.offset,
                    page.has_more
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
