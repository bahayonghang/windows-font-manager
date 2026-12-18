//! Headless specimen PNG rendering for CLI, MCP, HTTP API, and Agent clients.
//!
//! Powered by the pure-Rust rasterizer in `font_core::raster` (`ADR-0006`).

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use font_core::db::{FaceFilter, StateDbPool};
use font_core::model::{FaceId, FaceSlim};
use font_core::parser::parse_font_file;
use font_core::paths::normalize_path_key;
use font_core::raster::{RasterOptions, default_preview_text, rasterize_face_file, render_png};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::service::ServiceError;

pub const DEFAULT_SPECIMEN_SIZE_PX: f32 = 36.0;
pub const MIN_SPECIMEN_SIZE_PX: f32 = 8.0;
pub const MAX_SPECIMEN_SIZE_PX: f32 = 256.0;
pub const DEFAULT_SPECIMEN_THEME: &str = "light";

fn default_specimen_size() -> f32 {
    DEFAULT_SPECIMEN_SIZE_PX
}

fn default_specimen_theme() -> String {
    DEFAULT_SPECIMEN_THEME.to_owned()
}

/// Request payload for rendering a PNG **Specimen** of a single **Face**.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderSpecimenRequest {
    pub family: Option<String>,
    pub face_path: Option<PathBuf>,
    pub face_index: Option<u32>,
    pub text: Option<String>,
    #[serde(default = "default_specimen_size")]
    pub size_px: f32,
    #[serde(default = "default_specimen_theme")]
    pub theme: String,
    pub output_path: Option<PathBuf>,
    #[serde(default)]
    pub include_base64: bool,
}

impl Default for RenderSpecimenRequest {
    fn default() -> Self {
        Self {
            family: None,
            face_path: None,
            face_index: None,
            text: None,
            size_px: DEFAULT_SPECIMEN_SIZE_PX,
            theme: DEFAULT_SPECIMEN_THEME.to_owned(),
            output_path: None,
            include_base64: false,
        }
    }
}

/// Structured output returned after rendering a **Specimen** PNG.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RenderSpecimenResult {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub face_id: FaceId,
    pub family: String,
    pub style: String,
    pub missing_chars: Vec<char>,
    pub coverage_note: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base64: Option<String>,
}

struct ResolvedFace {
    id: FaceId,
    family: String,
    style: String,
    scripts: Vec<String>,
    cjk_count: u32,
}

/// Execute a specimen render request against indexed state and/or a direct font file path.
pub(crate) fn execute_render_specimen(
    db: &StateDbPool,
    data_root_dir: &Path,
    req: &RenderSpecimenRequest,
) -> Result<RenderSpecimenResult, ServiceError> {
    if !req.size_px.is_finite()
        || req.size_px < MIN_SPECIMEN_SIZE_PX
        || req.size_px > MAX_SPECIMEN_SIZE_PX
    {
        return Err(ServiceError::InvalidSpecimenArg(format!(
            "size_px must be between {MIN_SPECIMEN_SIZE_PX} and {MAX_SPECIMEN_SIZE_PX}, got {}",
            req.size_px
        )));
    }

    let (fg_rgba, bg_rgba) = resolve_theme_palette(&req.theme)?;
    let target = resolve_target_face(db, req)?;

    let text = match req.text.as_deref() {
        Some(t) if !t.is_empty() => t.to_owned(),
        _ => default_preview_text(&target.scripts, target.cjk_count).to_owned(),
    };

    let opts = RasterOptions {
        size_px: req.size_px,
        dpi_scale: 1.0,
        fg_rgba,
        bg_rgba,
        max_width_px: Some(1200),
        padding_px: 20,
        line_height_ratio: 1.4,
        max_lines: None,
    };

    let bitmap = rasterize_face_file(&target.id, &text, &opts)?;
    let png_bytes = render_png(&bitmap)?;

    let out_path = match &req.output_path {
        Some(path) => path.clone(),
        None => {
            let previews_dir = data_root_dir.join("previews");
            let hash = specimen_cache_hash(&target.id, &text, req.size_px, &req.theme);
            previews_dir.join(format!("{hash}.png"))
        }
    };

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|source| ServiceError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    fs::write(&out_path, &png_bytes).map_err(|source| ServiceError::Io {
        path: out_path.clone(),
        source,
    })?;

    let coverage_note = build_coverage_note(&bitmap.missing_chars);
    let base64 = if req.include_base64 {
        Some(BASE64_STANDARD.encode(&png_bytes))
    } else {
        None
    };

    Ok(RenderSpecimenResult {
        path: out_path,
        width: bitmap.width,
        height: bitmap.height,
        face_id: target.id,
        family: target.family,
        style: target.style,
        missing_chars: bitmap.missing_chars,
        coverage_note,
        base64,
    })
}

fn resolve_theme_palette(theme: &str) -> Result<([u8; 4], [u8; 4]), ServiceError> {
    match theme.trim().to_ascii_lowercase().as_str() {
        "light" => Ok(([0x1A, 0x1A, 0x1A, 0xFF], [0xFC, 0xFC, 0xFC, 0xFF])),
        "dark" => Ok(([0xF3, 0xF3, 0xF3, 0xFF], [0x20, 0x20, 0x20, 0xFF])),
        "oled" => Ok(([0xF5, 0xF5, 0xF5, 0xFF], [0x00, 0x00, 0x00, 0xFF])),
        other => Err(ServiceError::InvalidSpecimenArg(format!(
            "unsupported theme '{other}': expected light, dark, or oled"
        ))),
    }
}

fn resolve_target_face(
    db: &StateDbPool,
    req: &RenderSpecimenRequest,
) -> Result<ResolvedFace, ServiceError> {
    if let Some(ref face_path) = req.face_path {
        let index = req.face_index.unwrap_or(0);
        let id = FaceId {
            path: face_path.clone(),
            index,
        };

        // Prefer indexed metadata if present (releasing the read connection before any disk parse).
        let target_key = normalize_path_key(face_path);
        let indexed_match = db.with_read(|conn| {
            let (all_faces, _) = conn.list_faces(&FaceFilter::default(), usize::MAX, 0)?;
            Ok::<_, ServiceError>(
                all_faces
                    .into_iter()
                    .find(|f| f.id.index == index && normalize_path_key(&f.id.path) == target_key),
            )
        })?;
        if let Some(found) = indexed_match {
            return Ok(ResolvedFace {
                id: found.id,
                family: found.family,
                style: found.style,
                scripts: found.scripts,
                cjk_count: found.cjk_count,
            });
        }

        // Fall back to direct file parse so unindexed font files also work cleanly.
        let (_, parsed_faces) = parse_font_file(face_path)
            .map_err(|e| ServiceError::Raster(font_core::raster::RasterError::Parse(e)))?;
        let parsed = parsed_faces
            .into_iter()
            .find(|f| f.index == index)
            .ok_or_else(|| {
                ServiceError::NotFound(format!(
                    "face index {index} not found in {}",
                    face_path.display()
                ))
            })?;
        return Ok(ResolvedFace {
            id,
            family: parsed.family,
            style: parsed.style,
            scripts: parsed.scripts,
            cjk_count: parsed.cjk_count,
        });
    }

    if let Some(ref family) = req.family {
        let filter = FaceFilter {
            family: Some(family.clone()),
            ..Default::default()
        };
        let (faces, _) =
            db.with_read(|conn| Ok::<_, ServiceError>(conn.list_faces(&filter, usize::MAX, 0)?))?;
        if faces.is_empty() {
            return Err(ServiceError::NotFound(format!(
                "family '{family}' not found in index"
            )));
        }

        let chosen = if let Some(idx) = req.face_index {
            faces
                .into_iter()
                .find(|f| f.id.index == idx)
                .ok_or_else(|| {
                    ServiceError::NotFound(format!(
                        "family '{family}' has no indexed face with index {idx}"
                    ))
                })?
        } else {
            pick_representative_face(faces)
        };

        return Ok(ResolvedFace {
            id: chosen.id,
            family: chosen.family,
            style: chosen.style,
            scripts: chosen.scripts,
            cjk_count: chosen.cjk_count,
        });
    }

    Err(ServiceError::InvalidSpecimenArg(
        "either --family or --face-path must be specified".into(),
    ))
}

fn pick_representative_face(faces: Vec<FaceSlim>) -> FaceSlim {
    faces
        .into_iter()
        .min_by_key(|f| {
            let weight_dist = (i32::from(f.weight_class) - 400).abs();
            let italic_pen = if f.is_italic { 1000 } else { 0 };
            (weight_dist + italic_pen, f.id.index)
        })
        .expect("faces list checked non-empty")
}

fn specimen_cache_hash(face: &FaceId, text: &str, size_px: f32, theme: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(normalize_path_key(&face.path).as_bytes());
    hasher.update(b"\0");
    hasher.update(face.index.to_le_bytes());
    hasher.update(b"\0");
    hasher.update(text.as_bytes());
    hasher.update(b"\0");
    hasher.update(size_px.to_bits().to_le_bytes());
    hasher.update(b"\0");
    hasher.update(theme.to_ascii_lowercase().as_bytes());
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

fn build_coverage_note(missing_chars: &[char]) -> String {
    if missing_chars.is_empty() {
        return "All requested characters are covered by this face.".into();
    }
    let preview: String = missing_chars.iter().take(16).copied().collect();
    let suffix = if missing_chars.len() > 16 { "…" } else { "" };
    format!(
        "{} character(s) missing from this face (rendered as .notdef): {preview}{suffix}",
        missing_chars.len()
    )
}
