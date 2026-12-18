//! Pure-Rust off-thread font preview rasterizer, PNG encoder, and byte-bounded LRU cache.
//!
//! Strictly follows `ADR-0006`: loads exact `(path, face_index)` bytes (reusing
//! WOFF1 decompression from [`crate::parser`]) via [`swash::FontRef::from_index`],
//! never looks up fonts by family name, and never touches GPUI or Win32.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::UNIX_EPOCH;

use lru::LruCache;
use swash::scale::image::Content;
use swash::scale::{Render, ScaleContext, Source as ScaleSource, StrikeWith};
use swash::shape::ShapeContext;
use swash::zeno::Format;
use swash::{FontRef, GlyphId};
use thiserror::Error;

use crate::model::FaceId;
use crate::parser::{ParseError, unwrap_sfnt_bytes};
use crate::paths::normalize_path_key;

/// Hard safety ceiling per axis (prevents runaway allocations on pathological inputs).
const MAX_CANVAS_DIM: u32 = 8192;
/// Default memory ceiling for cached raw **Font file** bytes (128 MiB).
pub const DEFAULT_FONT_BYTES_CACHE_BYTES: usize = 128 * 1024 * 1024;
/// Default Chinese preview text for CJK-heavy faces.
pub const DEFAULT_CJK_PREVIEW_TEXT: &str =
    "永和九年，岁在癸丑，暮春之初，会于会稽山阴之兰亭。0123456789";
/// Default Latin preview text for non-CJK faces.
pub const DEFAULT_LATIN_PREVIEW_TEXT: &str = "Sphinx of black quartz, judge my vow. 0123456789";

#[derive(Debug, Error)]
pub enum RasterError {
    #[error("failed to read font file {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to unwrap font container: {0}")]
    Parse(#[from] ParseError),
    #[error("invalid or unsupported font face: {0}")]
    InvalidFont(String),
    #[error("invalid rasterization parameter: {0}")]
    InvalidParam(String),
    #[error("PNG encoding failed: {0}")]
    PngEncode(String),
}

/// Configuration for rasterizing text with a specific **Face**.
#[derive(Debug, Clone, PartialEq)]
pub struct RasterOptions {
    /// Logical font size in pixels (e.g. `8.0..=256.0`).
    pub size_px: f32,
    /// Display DPI scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`).
    pub dpi_scale: f32,
    /// Foreground ink colour in straight RGBA8 (`[r, g, b, a]`).
    pub fg_rgba: [u8; 4],
    /// Background fill colour in straight RGBA8 (`[r, g, b, a]`). Use `[0, 0, 0, 0]` for transparent.
    pub bg_rgba: [u8; 4],
    /// Optional maximum logical width in pixels; wraps text across lines when exceeded.
    pub max_width_px: Option<u32>,
    /// Logical padding around the rendered text in pixels.
    pub padding_px: u32,
    /// Minimum line-height ratio relative to `size_px`.
    pub line_height_ratio: f32,
    /// Optional maximum number of visual lines to render.
    pub max_lines: Option<usize>,
}

impl Default for RasterOptions {
    fn default() -> Self {
        Self {
            size_px: 28.0,
            dpi_scale: 1.0,
            fg_rgba: [26, 26, 26, 255],
            bg_rgba: [0, 0, 0, 0],
            max_width_px: None,
            padding_px: 6,
            line_height_ratio: 1.35,
            max_lines: None,
        }
    }
}

/// Rasterized RGBA8 bitmap produced by [`rasterize_face_file`] or [`rasterize_font_bytes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RasterBitmap {
    /// Bitmap width in device pixels.
    pub width: u32,
    /// Bitmap height in device pixels.
    pub height: u32,
    /// Tightly packed straight RGBA8 pixel data (`width * height * 4` bytes).
    pub pixels: Vec<u8>,
    /// Deduplicated non-whitespace characters that mapped to glyph ID `0` (`.notdef`).
    pub missing_chars: Vec<char>,
    /// Total shaped glyphs rendered (including `.notdef` fallbacks).
    pub glyph_count: usize,
}

impl RasterBitmap {
    /// Pixel buffer memory footprint in bytes.
    pub fn byte_len(&self) -> usize {
        self.pixels.len()
    }

    /// Convert straight RGBA8 pixels to straight BGRA8 (`[b, g, r, a]`) for GPUI `RenderImage`.
    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = self.pixels.clone();
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        out
    }

    /// Count pixels whose colour/alpha differs from `bg_rgba` (useful for tests and diagnostics).
    pub fn non_background_pixel_count(&self, bg_rgba: [u8; 4]) -> usize {
        self.pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| **px != bg_rgba)
            .count()
    }
}

/// Choose a sensible default preview pangram based on script coverage and CJK ideograph count.
pub fn default_preview_text(scripts: &[String], cjk_count: u32) -> &'static str {
    let has_cjk_script = scripts
        .iter()
        .any(|s| matches!(s.as_str(), "Han" | "Hiragana" | "Katakana" | "Hangul"));
    if cjk_count >= 100 || has_cjk_script {
        DEFAULT_CJK_PREVIEW_TEXT
    } else {
        DEFAULT_LATIN_PREVIEW_TEXT
    }
}

/// Stable 64-bit FNV-1a hash for preview text cache keys (no OS/random seed drift).
pub fn hash_preview_text(text: &str) -> u64 {
    const OFFSET_BASIS: u64 = 14_695_981_039_346_656_037;
    const PRIME: u64 = 1_099_511_628_211;
    let mut hash = OFFSET_BASIS;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Process-wide bounded single-flight **Font file** byte cache (`128 MiB` ceiling).
///
/// Shared by [`rasterize_face_file`], `wfm::FontService::render_specimen`, and GPUI's
/// `PreviewCache`. Every disk load uses [`std::fs::read`] so the OS file handle closes
/// immediately before bytes enter memory (never `mmap`).
pub fn global_font_bytes_cache() -> &'static FontBytesCache {
    static GLOBAL: OnceLock<FontBytesCache> = OnceLock::new();
    GLOBAL.get_or_init(|| FontBytesCache::new(DEFAULT_FONT_BYTES_CACHE_BYTES))
}

/// Load a **Font file** through [`global_font_bytes_cache`] and rasterize `text` using
/// the exact `(path, index)` **Face**.
pub fn rasterize_face_file(
    face: &FaceId,
    text: &str,
    opts: &RasterOptions,
) -> Result<RasterBitmap, RasterError> {
    rasterize_face_file_with_cache(global_font_bytes_cache(), face, text, opts)
}

/// Load a **Font file** through an explicit [`FontBytesCache`] and rasterize `text` using
/// the exact `(path, index)` **Face**.
pub fn rasterize_face_file_with_cache(
    cache: &FontBytesCache,
    face: &FaceId,
    text: &str,
    opts: &RasterOptions,
) -> Result<RasterBitmap, RasterError> {
    let bytes = cache.get_or_load(&face.path)?;
    rasterize_font_bytes(&bytes, face.index, text, opts)
}

/// Rasterize `text` directly from raw `.ttf` / `.otf` / `.ttc` / `.otc` / `.woff` bytes
/// at the exact `face_index`.
pub fn rasterize_font_bytes(
    bytes: &[u8],
    face_index: u32,
    text: &str,
    opts: &RasterOptions,
) -> Result<RasterBitmap, RasterError> {
    validate_options(opts)?;

    let sfnt = unwrap_sfnt_bytes(bytes)?;
    let font = FontRef::from_index(&sfnt, face_index as usize).ok_or_else(|| {
        RasterError::InvalidFont(format!(
            "cannot resolve face index {face_index} in font data"
        ))
    })?;

    // Reject containers with invalid/missing critical SFNT metrics early so corrupt files fail cleanly.
    if font.attributes().stretch().raw() == 0 && font.metrics(&[]).units_per_em == 0 {
        return Err(RasterError::InvalidFont(
            "font missing valid head/unitsPerEm table".into(),
        ));
    }

    let scaled_size = (opts.size_px * opts.dpi_scale).clamp(1.0, 1024.0);
    let pad = (opts.padding_px as f32 * opts.dpi_scale).round();

    let raw_metrics = font.metrics(&[]).scale(scaled_size);
    let (ascent, descent, leading) = if raw_metrics.ascent > 0.0 || raw_metrics.descent > 0.0 {
        (
            raw_metrics.ascent.max(scaled_size * 0.5),
            raw_metrics.descent.abs().max(scaled_size * 0.12),
            raw_metrics.leading.max(0.0),
        )
    } else {
        (scaled_size * 0.8, scaled_size * 0.2, scaled_size * 0.15)
    };
    let line_height = (ascent + descent + leading)
        .max(scaled_size * opts.line_height_ratio)
        .ceil();

    let mut missing_chars = Vec::new();
    let mut missing_seen = HashSet::new();

    let max_content_width = opts
        .max_width_px
        .map(|mw| ((mw as f32 * opts.dpi_scale) - 2.0 * pad).max(scaled_size));

    let mut shape_ctx = ShapeContext::new();
    let mut visual_lines: Vec<VisualLine> = Vec::new();

    if text.is_empty() {
        visual_lines.push(VisualLine::default());
    } else {
        for raw_para in text.split('\n') {
            let para = raw_para.strip_suffix('\r').unwrap_or(raw_para);
            if para.is_empty() {
                visual_lines.push(VisualLine::default());
                continue;
            }
            let clusters = shape_paragraph(
                &mut shape_ctx,
                font,
                scaled_size,
                para,
                &mut missing_chars,
                &mut missing_seen,
            );
            wrap_clusters_into_lines(clusters, max_content_width, &mut visual_lines);
        }
    }

    if let Some(limit) = opts.max_lines
        && limit > 0
        && visual_lines.len() > limit
    {
        visual_lines.truncate(limit);
    }

    let total_glyphs: usize = visual_lines.iter().map(|l| l.glyphs.len()).sum();
    let content_w = visual_lines.iter().map(|l| l.width).fold(0.0f32, f32::max);

    let desired_w = if let Some(max_w) = opts.max_width_px {
        let cap = (max_w as f32 * opts.dpi_scale).ceil();
        (content_w + 2.0 * pad).ceil().min(cap).max(1.0)
    } else {
        (content_w + 2.0 * pad).ceil().max(1.0)
    };
    let desired_h = (visual_lines.len() as f32 * line_height + 2.0 * pad)
        .ceil()
        .max(1.0);

    let width = (desired_w as u32).clamp(1, MAX_CANVAS_DIM);
    let height = (desired_h as u32).clamp(1, MAX_CANVAS_DIM);

    let mut pixels = vec![0u8; (width as usize) * (height as usize) * 4];
    if opts.bg_rgba != [0, 0, 0, 0] {
        for chunk in pixels.as_chunks_mut::<4>().0 {
            chunk.copy_from_slice(&opts.bg_rgba);
        }
    }

    let mut scale_ctx = ScaleContext::new();
    let mut scaler = scale_ctx.builder(font).size(scaled_size).hint(true).build();

    let sources = [
        ScaleSource::ColorOutline(0),
        ScaleSource::ColorBitmap(StrikeWith::BestFit),
        ScaleSource::Outline,
    ];

    for (line_idx, line) in visual_lines.iter().enumerate() {
        let baseline_y = pad + line_idx as f32 * line_height + ascent;
        let mut pen_x = pad;

        for glyph in &line.glyphs {
            let gx = pen_x + glyph.x;
            let gy = baseline_y - glyph.y;

            let rendered = Render::new(&sources)
                .format(Format::Alpha)
                .default_color(opts.fg_rgba)
                .render(&mut scaler, glyph.id);

            let mut drew_pixels = false;
            if let Some(img) = rendered
                && img.placement.width > 0
                && img.placement.height > 0
            {
                let dst_x = gx.floor() as i32 + img.placement.left;
                let dst_y = gy.floor() as i32 - img.placement.top;
                blit_glyph_image(&mut pixels, width, height, dst_x, dst_y, &img, opts.fg_rgba);
                drew_pixels = true;
            }

            // Guarantee a visible `.notdef` box whenever a character maps to glyph 0
            // and the font lacks a visible `.notdef` outline.
            if glyph.id == 0 && !drew_pixels {
                draw_fallback_notdef_box(
                    &mut pixels,
                    width,
                    height,
                    gx.floor() as i32,
                    baseline_y.floor() as i32,
                    scaled_size,
                    ascent,
                    opts.fg_rgba,
                );
            }

            let advance = if glyph.advance > 0.0 {
                glyph.advance
            } else if glyph.id == 0 {
                (scaled_size * 0.65).max(4.0)
            } else {
                0.0
            };
            pen_x += advance;
        }
    }

    Ok(RasterBitmap {
        width,
        height,
        pixels,
        missing_chars,
        glyph_count: total_glyphs,
    })
}

/// Encode a [`RasterBitmap`] into standard RGBA8 PNG bytes.
pub fn render_png(bitmap: &RasterBitmap) -> Result<Vec<u8>, RasterError> {
    let expected = (bitmap.width as usize)
        .checked_mul(bitmap.height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| RasterError::PngEncode("canvas dimension overflow".into()))?;
    if bitmap.pixels.len() != expected {
        return Err(RasterError::PngEncode(format!(
            "pixel buffer size mismatch: expected {expected}, got {}",
            bitmap.pixels.len()
        )));
    }

    let mut buf = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut buf, bitmap.width, bitmap.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RasterError::PngEncode(e.to_string()))?;
        writer
            .write_image_data(&bitmap.pixels)
            .map_err(|e| RasterError::PngEncode(e.to_string()))?;
    }
    Ok(buf)
}

/// Pure-Rust byte-bounded LRU cache enforcing `current_bytes() <= max_bytes()`.
///
/// Shared by unit tests and GPUI's `PreviewCache` so evicted values (such as
/// `Arc<RenderImage>`) are returned to callers for deterministic GPU teardown.
pub struct BoundedRasterCache<K, V> {
    cache: LruCache<K, (V, usize)>,
    current_bytes: usize,
    max_bytes: usize,
}

impl<K: Eq + Hash, V> BoundedRasterCache<K, V> {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            cache: LruCache::unbounded(),
            current_bytes: 0,
            max_bytes,
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn current_bytes(&self) -> usize {
        self.current_bytes
    }

    pub fn len(&self) -> usize {
        self.cache.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }

    /// Look up `key`, promoting it to most-recently-used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.cache.get(key).map(|(v, _)| v)
    }

    /// Look up `key` without modifying recency order.
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.cache.peek(key).map(|(v, _)| v)
    }

    /// Insert `(key, value)` accounting for `bytes` and evicting LRU entries as needed
    /// so `current_bytes() <= max_bytes()` holds unconditionally.
    ///
    /// Returns every evicted or replaced `(K, V)` pair. If a single entry exceeds
    /// `max_bytes`, it is not retained in the cache and is returned in `evicted`.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<(K, V)> {
        let mut evicted = Vec::new();

        if let Some((old_key, (old_val, old_bytes))) = self.cache.pop_entry(&key) {
            self.current_bytes = self.current_bytes.saturating_sub(old_bytes);
            evicted.push((old_key, old_val));
        }

        if bytes > self.max_bytes {
            evicted.push((key, value));
            return evicted;
        }

        while self.current_bytes.saturating_add(bytes) > self.max_bytes {
            let Some((ek, (ev, ebytes))) = self.cache.pop_lru() else {
                break;
            };
            self.current_bytes = self.current_bytes.saturating_sub(ebytes);
            evicted.push((ek, ev));
        }

        self.cache.put(key, (value, bytes));
        self.current_bytes = self.current_bytes.saturating_add(bytes);
        evicted
    }

    /// Remove `key` if present, subtracting its accounted byte size and returning the evicted value.
    pub fn remove(&mut self, key: &K) -> Option<V> {
        let (_, (val, bytes)) = self.cache.pop_entry(key)?;
        self.current_bytes = self.current_bytes.saturating_sub(bytes);
        Some(val)
    }

    /// Evict all entries whose key satisfies `predicate`, returning every removed `(K, V)` pair.
    pub fn remove_where<F>(&mut self, mut predicate: F) -> Vec<(K, V)>
    where
        K: Clone,
        F: FnMut(&K) -> bool,
    {
        let keys_to_remove: Vec<K> = self
            .cache
            .iter()
            .filter(|(k, _)| predicate(k))
            .map(|(k, _)| k.clone())
            .collect();
        let mut evicted = Vec::with_capacity(keys_to_remove.len());
        for k in keys_to_remove {
            if let Some((ek, (ev, ebytes))) = self.cache.pop_entry(&k) {
                self.current_bytes = self.current_bytes.saturating_sub(ebytes);
                evicted.push((ek, ev));
            }
        }
        evicted
    }

    /// Evict every entry and return all `(K, V)` pairs.
    pub fn clear(&mut self) -> Vec<(K, V)> {
        let mut evicted = Vec::with_capacity(self.cache.len());
        while let Some((k, (v, _))) = self.cache.pop_lru() {
            evicted.push((k, v));
        }
        self.current_bytes = 0;
        evicted
    }
}

type FontBytesReader = dyn Fn(&Path) -> std::io::Result<Vec<u8>> + Send + Sync;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileStamp {
    file_size: u64,
    mtime_secs: i64,
    mtime_nanos: u32,
}

#[derive(Clone)]
struct CachedFontBytes {
    stamp: FileStamp,
    bytes: Arc<[u8]>,
}

#[derive(Clone)]
struct FlightFailure {
    kind: std::io::ErrorKind,
    message: String,
}

type FlightOutcome = Result<Arc<[u8]>, FlightFailure>;

struct FlightSlot {
    outcome: Mutex<Option<FlightOutcome>>,
    ready: Condvar,
    suppress_store: AtomicBool,
}

impl FlightSlot {
    fn new() -> Self {
        Self {
            outcome: Mutex::new(None),
            ready: Condvar::new(),
            suppress_store: AtomicBool::new(false),
        }
    }

    fn finish(&self, result: FlightOutcome) {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(result);
        drop(guard);
        self.ready.notify_all();
    }

    fn wait(&self, path: &Path) -> Result<Arc<[u8]>, RasterError> {
        let mut guard = self
            .outcome
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let outcome = loop {
            if let Some(ref done) = *guard {
                break done.clone();
            }
            guard = self
                .ready
                .wait(guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        };
        drop(guard);
        match outcome {
            Ok(bytes) => Ok(bytes),
            Err(fail) => Err(RasterError::Io {
                path: path.to_path_buf(),
                source: std::io::Error::new(fail.kind, fail.message),
            }),
        }
    }
}

struct FontBytesCacheInner {
    lru: BoundedRasterCache<String, CachedFontBytes>,
    in_flight: HashMap<(String, FileStamp), Arc<FlightSlot>>,
}

/// Thread-safe, byte-bounded raw **Font file** cache with single-flight deduplication.
///
/// Design invariants:
/// - Keyed by [`normalize_path_key`] and validated against `(file_size, mtime_secs, mtime_nanos)`
///   so in-place modifications or replacements automatically invalidate stale bytes.
/// - Concurrent misses for the same `(normalized_path, stamp)` coalesce into a single disk read
///   via [`Condvar`], sharing one immutable `Arc<[u8]>` across all callers.
/// - Reads via [`std::fs::read`] so OS file handles close immediately upon load (never `mmap`),
///   preventing Windows sharing/move locks when moving a previewed **Library** font to **Trash**.
/// - Strictly honours `current_bytes() <= max_bytes()`; oversized files (`> max_bytes`) are
///   shared across concurrent waiters of the active flight without being retained in the LRU.
pub struct FontBytesCache {
    inner: Mutex<FontBytesCacheInner>,
    disk_loads: AtomicU64,
    reader: Box<FontBytesReader>,
}

struct FlightLeaderGuard<'a> {
    cache: &'a FontBytesCache,
    flight_key: (String, FileStamp),
    flight: Arc<FlightSlot>,
    completed: bool,
}

impl Drop for FlightLeaderGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            {
                let mut inner = self.cache.lock_inner();
                inner.in_flight.remove(&self.flight_key);
            }
            self.flight.finish(Err(FlightFailure {
                kind: std::io::ErrorKind::Other,
                message: "single-flight font byte reader panicked".into(),
            }));
        }
    }
}

impl FontBytesCache {
    /// Create a byte-bounded font file cache backed by [`std::fs::read`].
    pub fn new(max_bytes: usize) -> Self {
        Self::with_reader(max_bytes, |path| fs::read(path))
    }

    /// Create a byte-bounded font file cache with a custom byte-loading adapter (for deterministic tests).
    pub fn with_reader<F>(max_bytes: usize, reader: F) -> Self
    where
        F: Fn(&Path) -> std::io::Result<Vec<u8>> + Send + Sync + 'static,
    {
        Self {
            inner: Mutex::new(FontBytesCacheInner {
                lru: BoundedRasterCache::new(max_bytes),
                in_flight: HashMap::new(),
            }),
            disk_loads: AtomicU64::new(0),
            reader: Box::new(reader),
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, FontBytesCacheInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn max_bytes(&self) -> usize {
        self.lock_inner().lru.max_bytes()
    }

    pub fn current_bytes(&self) -> usize {
        self.lock_inner().lru.current_bytes()
    }

    pub fn len(&self) -> usize {
        self.lock_inner().lru.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock_inner().lru.is_empty()
    }

    /// Return `true` if `path` currently resides in the in-memory LRU cache.
    pub fn contains_path(&self, path: &Path) -> bool {
        let key = normalize_path_key(path);
        self.lock_inner().lru.peek(&key).is_some()
    }

    /// Total number of underlying disk reads executed by single-flight leaders.
    pub fn disk_load_count(&self) -> u64 {
        self.disk_loads.load(Ordering::Acquire)
    }

    /// Actively evict cached bytes for `path` (and suppress retention of any in-flight read
    /// for `path`). Returns `true` if a cached entry was present and removed.
    pub fn evict_path(&self, path: &Path) -> bool {
        let key = normalize_path_key(path);
        let mut inner = self.lock_inner();
        for ((flight_key, _), flight) in &inner.in_flight {
            if flight_key == &key {
                flight.suppress_store.store(true, Ordering::Release);
            }
        }
        inner.lru.remove(&key).is_some()
    }

    /// Clear all cached font bytes and suppress retention of any currently in-flight reads.
    pub fn clear(&self) {
        let mut inner = self.lock_inner();
        for flight in inner.in_flight.values() {
            flight.suppress_store.store(true, Ordering::Release);
        }
        inner.lru.clear();
    }

    /// Look up validated bytes for `path` or coalesce concurrent misses into a single disk read.
    pub fn get_or_load(&self, path: &Path) -> Result<Arc<[u8]>, RasterError> {
        let key = normalize_path_key(path);
        let stamp = match read_file_stamp(path) {
            Ok(stamp) => stamp,
            Err(source) => {
                // Drop any stale cached bytes if the file was removed or became inaccessible.
                self.lock_inner().lru.remove(&key);
                return Err(RasterError::Io {
                    path: path.to_path_buf(),
                    source,
                });
            }
        };

        let flight = {
            let mut inner = self.lock_inner();
            if let Some(hit) = inner.lru.get(&key) {
                if hit.stamp == stamp {
                    return Ok(hit.bytes.clone());
                }
                inner.lru.remove(&key);
            }

            let flight_key = (key.clone(), stamp);
            if let Some(existing) = inner.in_flight.get(&flight_key).cloned() {
                drop(inner);
                return existing.wait(path);
            }

            let created = Arc::new(FlightSlot::new());
            inner.in_flight.insert(flight_key, created.clone());
            created
        };

        let flight_key = (key.clone(), stamp);
        let mut leader_guard = FlightLeaderGuard {
            cache: self,
            flight_key: flight_key.clone(),
            flight: flight.clone(),
            completed: false,
        };

        self.disk_loads.fetch_add(1, Ordering::AcqRel);
        let read_result = (self.reader)(path);

        match read_result {
            Ok(raw) => {
                let shared: Arc<[u8]> = Arc::from(raw);
                let byte_len = shared.len();
                {
                    let mut inner = self.lock_inner();
                    inner.in_flight.remove(&flight_key);
                    let already_newer = inner.lru.peek(&key).is_some_and(|existing| {
                        existing.stamp != stamp
                            && (existing.stamp.mtime_secs, existing.stamp.mtime_nanos)
                                >= (stamp.mtime_secs, stamp.mtime_nanos)
                    });
                    if !flight.suppress_store.load(Ordering::Acquire) && !already_newer {
                        inner.lru.insert(
                            key,
                            CachedFontBytes {
                                stamp,
                                bytes: shared.clone(),
                            },
                            byte_len,
                        );
                    }
                }
                leader_guard.completed = true;
                flight.finish(Ok(shared.clone()));
                Ok(shared)
            }
            Err(source) => {
                let failure = FlightFailure {
                    kind: source.kind(),
                    message: source.to_string(),
                };
                {
                    let mut inner = self.lock_inner();
                    inner.in_flight.remove(&flight_key);
                }
                leader_guard.completed = true;
                flight.finish(Err(failure));
                Err(RasterError::Io {
                    path: path.to_path_buf(),
                    source,
                })
            }
        }
    }
}

fn read_file_stamp(path: &Path) -> std::io::Result<FileStamp> {
    let meta = fs::metadata(path)?;
    let file_size = meta.len();
    let (mtime_secs, mtime_nanos) = match meta.modified() {
        Ok(t) => match t.duration_since(UNIX_EPOCH) {
            Ok(d) => (d.as_secs() as i64, d.subsec_nanos()),
            Err(e) => {
                let d = e.duration();
                (-(d.as_secs() as i64), d.subsec_nanos())
            }
        },
        Err(_) => (0, 0),
    };
    Ok(FileStamp {
        file_size,
        mtime_secs,
        mtime_nanos,
    })
}

/// Convenience helper for loading & rasterizing from a path + face index directly.
pub fn rasterize_path(
    path: &Path,
    face_index: u32,
    text: &str,
    opts: &RasterOptions,
) -> Result<RasterBitmap, RasterError> {
    rasterize_face_file(
        &FaceId {
            path: path.to_path_buf(),
            index: face_index,
        },
        text,
        opts,
    )
}

/// Convenience helper for loading & rasterizing from a path + face index through an explicit [`FontBytesCache`].
pub fn rasterize_path_with_cache(
    cache: &FontBytesCache,
    path: &Path,
    face_index: u32,
    text: &str,
    opts: &RasterOptions,
) -> Result<RasterBitmap, RasterError> {
    rasterize_face_file_with_cache(
        cache,
        &FaceId {
            path: path.to_path_buf(),
            index: face_index,
        },
        text,
        opts,
    )
}

// ---------------------------------------------------------------------------
// Internal shaping, wrapping, and software alpha compositing
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct PositionedGlyph {
    id: GlyphId,
    x: f32,
    y: f32,
    advance: f32,
}

#[derive(Debug, Clone)]
struct ShapedCluster {
    glyphs: Vec<PositionedGlyph>,
    advance: f32,
    is_whitespace: bool,
    break_after: bool,
}

#[derive(Debug, Default)]
struct VisualLine {
    glyphs: Vec<PositionedGlyph>,
    width: f32,
}

fn validate_options(opts: &RasterOptions) -> Result<(), RasterError> {
    if !opts.size_px.is_finite() || opts.size_px <= 0.0 || opts.size_px > 512.0 {
        return Err(RasterError::InvalidParam(format!(
            "size_px must be finite and within (0, 512], got {}",
            opts.size_px
        )));
    }
    if !opts.dpi_scale.is_finite() || opts.dpi_scale <= 0.0 || opts.dpi_scale > 8.0 {
        return Err(RasterError::InvalidParam(format!(
            "dpi_scale must be finite and within (0, 8], got {}",
            opts.dpi_scale
        )));
    }
    Ok(())
}

fn shape_paragraph(
    shape_ctx: &mut ShapeContext,
    font: FontRef<'_>,
    scaled_size: f32,
    para: &str,
    missing_chars: &mut Vec<char>,
    missing_seen: &mut HashSet<char>,
) -> Vec<ShapedCluster> {
    let mut shaper = shape_ctx.builder(font).size(scaled_size).build();
    shaper.add_str(para);

    let mut clusters = Vec::new();
    shaper.shape_with(|cluster| {
        let range = cluster.source.to_range();
        let src_slice = para.get(range).unwrap_or("");
        let is_ws = !src_slice.is_empty() && src_slice.chars().all(char::is_whitespace);

        let has_notdef = cluster.glyphs.iter().any(|g| g.id == 0)
            || (cluster.glyphs.is_empty()
                && src_slice
                    .chars()
                    .any(|c| !c.is_whitespace() && !c.is_control()));

        if has_notdef {
            for ch in src_slice.chars() {
                if !ch.is_whitespace() && !ch.is_control() && missing_seen.insert(ch) {
                    missing_chars.push(ch);
                }
            }
        }

        let mut glyphs = Vec::with_capacity(cluster.glyphs.len());
        let mut advance = 0.0f32;
        for g in cluster.glyphs {
            let adv = if g.advance > 0.0 {
                g.advance
            } else if g.id == 0 {
                (scaled_size * 0.65).max(4.0)
            } else {
                0.0
            };
            glyphs.push(PositionedGlyph {
                id: g.id,
                x: g.x,
                y: g.y,
                advance: adv,
            });
            advance += adv;
        }

        // If shaper emitted zero glyphs for a visible missing character, emit a synthetic `.notdef`.
        if glyphs.is_empty() && has_notdef {
            let adv = (scaled_size * 0.65).max(4.0);
            glyphs.push(PositionedGlyph {
                id: 0,
                x: 0.0,
                y: 0.0,
                advance: adv,
            });
            advance = adv;
        }

        let break_after = is_ws || src_slice.chars().any(is_cjk_breakable);
        clusters.push(ShapedCluster {
            glyphs,
            advance,
            is_whitespace: is_ws,
            break_after,
        });
    });

    clusters
}

fn is_cjk_breakable(ch: char) -> bool {
    let cp = ch as u32;
    matches!(
        cp,
        0x3000..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xAC00..=0xD7AF | 0xFF00..=0xFFEF
    )
}

fn wrap_clusters_into_lines(
    clusters: Vec<ShapedCluster>,
    max_content_width: Option<f32>,
    out: &mut Vec<VisualLine>,
) {
    let Some(max_w) = max_content_width else {
        let mut line = VisualLine::default();
        for cluster in clusters {
            line.glyphs.extend(cluster.glyphs);
            line.width += cluster.advance;
        }
        out.push(line);
        return;
    };

    let mut current = VisualLine::default();
    let mut pending_word: Vec<ShapedCluster> = Vec::new();
    let mut pending_width = 0.0f32;

    let flush_word = |current: &mut VisualLine,
                      out: &mut Vec<VisualLine>,
                      word: &mut Vec<ShapedCluster>,
                      word_w: &mut f32| {
        if word.is_empty() {
            return;
        }
        if current.width > 0.0 && current.width + *word_w > max_w {
            out.push(std::mem::take(current));
        }
        // If a single word alone exceeds max_w, break by cluster cleanly.
        if current.width == 0.0 && *word_w > max_w {
            for cluster in word.drain(..) {
                if current.width > 0.0 && current.width + cluster.advance > max_w {
                    out.push(std::mem::take(current));
                }
                current.glyphs.extend(cluster.glyphs);
                current.width += cluster.advance;
            }
        } else {
            for cluster in word.drain(..) {
                current.glyphs.extend(cluster.glyphs);
                current.width += cluster.advance;
            }
        }
        *word_w = 0.0;
    };

    for cluster in clusters {
        let is_ws = cluster.is_whitespace;
        let break_after = cluster.break_after;
        let adv = cluster.advance;
        pending_word.push(cluster);
        pending_width += adv;

        if break_after {
            flush_word(&mut current, out, &mut pending_word, &mut pending_width);
            if is_ws && current.width >= max_w {
                out.push(std::mem::take(&mut current));
            }
        }
    }
    flush_word(&mut current, out, &mut pending_word, &mut pending_width);
    if !current.glyphs.is_empty() || out.is_empty() {
        out.push(current);
    }
}

fn blit_glyph_image(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    dst_x: i32,
    dst_y: i32,
    img: &swash::scale::image::Image,
    fg_rgba: [u8; 4],
) {
    let gw = img.placement.width as i32;
    let gh = img.placement.height as i32;
    let cw = canvas_w as i32;
    let ch = canvas_h as i32;

    for row in 0..gh {
        let py = dst_y + row;
        if py < 0 || py >= ch {
            continue;
        }
        for col in 0..gw {
            let px = dst_x + col;
            if px < 0 || px >= cw {
                continue;
            }
            let src_idx = (row * gw + col) as usize;
            let dst_off = ((py * cw + px) * 4) as usize;

            match img.content {
                Content::Mask => {
                    let cov = img.data.get(src_idx).copied().unwrap_or(0);
                    if cov == 0 {
                        continue;
                    }
                    let src_a = ((u16::from(fg_rgba[3]) * u16::from(cov) + 127) / 255) as u8;
                    blend_over(
                        &mut canvas[dst_off..dst_off + 4],
                        [fg_rgba[0], fg_rgba[1], fg_rgba[2], src_a],
                    );
                }
                Content::Color => {
                    let base = src_idx * 4;
                    if base + 4 <= img.data.len() {
                        let src = [
                            img.data[base],
                            img.data[base + 1],
                            img.data[base + 2],
                            img.data[base + 3],
                        ];
                        if src[3] > 0 {
                            blend_over(&mut canvas[dst_off..dst_off + 4], src);
                        }
                    }
                }
                Content::SubpixelMask => {
                    let base = src_idx * 4;
                    if base + 3 <= img.data.len() {
                        let cov = ((u16::from(img.data[base])
                            + u16::from(img.data[base + 1])
                            + u16::from(img.data[base + 2]))
                            / 3) as u8;
                        if cov > 0 {
                            let src_a =
                                ((u16::from(fg_rgba[3]) * u16::from(cov) + 127) / 255) as u8;
                            blend_over(
                                &mut canvas[dst_off..dst_off + 4],
                                [fg_rgba[0], fg_rgba[1], fg_rgba[2], src_a],
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Draw a clean hollow `.notdef` box directly into the RGBA canvas when a font's
/// glyph 0 has no outline of its own.
#[allow(clippy::too_many_arguments)]
fn draw_fallback_notdef_box(
    canvas: &mut [u8],
    canvas_w: u32,
    canvas_h: u32,
    origin_x: i32,
    baseline_y: i32,
    scaled_size: f32,
    ascent: f32,
    fg_rgba: [u8; 4],
) {
    let box_w = (scaled_size * 0.52).round().max(5.0) as i32;
    let box_h = (ascent * 0.78).round().max(7.0) as i32;
    let stroke = (scaled_size / 16.0).round().clamp(1.0, 3.0) as i32;
    let x0 = origin_x + (scaled_size * 0.06).round() as i32;
    let y0 = baseline_y - box_h;
    let x1 = x0 + box_w;
    let y1 = baseline_y;

    let cw = canvas_w as i32;
    let ch = canvas_h as i32;

    for py in y0..y1 {
        if py < 0 || py >= ch {
            continue;
        }
        for px in x0..x1 {
            if px < 0 || px >= cw {
                continue;
            }
            let on_border =
                px < x0 + stroke || px >= x1 - stroke || py < y0 + stroke || py >= y1 - stroke;
            if on_border {
                let dst_off = ((py * cw + px) * 4) as usize;
                blend_over(&mut canvas[dst_off..dst_off + 4], fg_rgba);
            }
        }
    }
}

/// Straight-alpha Porter-Duff source-over composite (halo-free on transparent and opaque canvases).
fn blend_over(dst: &mut [u8], src: [u8; 4]) {
    let sa = src[3];
    if sa == 0 {
        return;
    }
    if sa == 255 || dst[3] == 0 {
        dst.copy_from_slice(&src);
        return;
    }
    let saf = f32::from(sa) / 255.0;
    let daf = f32::from(dst[3]) / 255.0;
    let out_a = saf + daf * (1.0 - saf);
    if out_a <= 0.0 {
        return;
    }
    let inv = 1.0 - saf;
    for c in 0..3 {
        let sc = f32::from(src[c]) / 255.0;
        let dc = f32::from(dst[c]) / 255.0;
        let oc = (sc * saf + dc * daf * inv) / out_a;
        dst[c] = (oc.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    dst[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}
