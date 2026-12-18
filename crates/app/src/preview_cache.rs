//! Background pure-Rust preview rasterizer pool and bounded LRU `RenderImage` cache.
//!
//! Strictly follows `ADR-0006`:
//! - Rasterizes exact `(path, index)` faces off the UI thread on 2–4 worker threads.
//! - Swizzles RGBA8 -> BGRA8 when constructing GPUI [`RenderImage`] frames.
//! - Enforces a strict byte budget (default 64 MiB) via [`BoundedRasterCache`] and
//!   releases evicted GPU textures through [`Window::drop_image`].
//! - Uses a generation counter so fast scrolling / slider dragging cancels stale
//!   queued jobs cleanly with zero idle polling timers.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use font_core::model::FaceId;
use font_core::paths::normalize_path_key;
use font_core::raster::{
    BoundedRasterCache, RasterOptions, global_font_bytes_cache, hash_preview_text,
    rasterize_face_file,
};
use gpui_kit::{RenderImage, Window};
use image::{Frame, RgbaImage};
use smallvec::SmallVec;

use crate::theme::Tint;

/// Default GPU/CPU memory ceiling for cached preview bitmaps (64 MiB).
pub const DEFAULT_CACHE_BYTES: usize = 64 * 1024 * 1024;
/// Maximum pending queued raster jobs before oldest off-screen items are dropped.
const MAX_PENDING_JOBS: usize = 128;
/// Cap on remembered failure messages so broken fonts do not retry every frame.
const MAX_FAILED_KEYS: usize = 256;

/// Cache key uniquely identifying one rasterized preview strip (`ADR-0006`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PreviewKey {
    pub face_id: FaceId,
    pub text_hash: u64,
    pub size_bucket_x2: u16,
    pub ink_channels: [u8; 3],
    pub dpi_bucket: u16,
    pub max_width_bucket: u16,
    pub max_lines: u8,
}

impl PreviewKey {
    pub fn from_request(req: &PreviewRequest) -> Self {
        let size_bucket_x2 = (req.size_px.clamp(8.0, 96.0) * 2.0).round() as u16;
        let dpi_bucket = (req.dpi_scale.clamp(0.5, 4.0) * 100.0).round() as u16;
        // Quantize width in 32 px buckets so minor resize jitter keeps cache hits warm.
        let max_width_bucket = (req.max_width_px.max(64).div_ceil(32) * 32).min(4096) as u16;
        Self {
            face_id: req.face_id.clone(),
            text_hash: hash_preview_text(&req.text),
            size_bucket_x2,
            ink_channels: req.ink_channels,
            dpi_bucket,
            max_width_bucket,
            max_lines: req.max_lines,
        }
    }
}

/// Parameters for rasterizing one preview image on a background worker.
#[derive(Debug, Clone)]
pub struct PreviewRequest {
    pub face_id: FaceId,
    pub text: String,
    pub size_px: f32,
    pub dpi_scale: f32,
    pub ink_channels: [u8; 3],
    pub max_width_px: u32,
    pub max_lines: u8,
}

/// Ready-to-paint cached preview bitmap and its logical display dimensions.
#[derive(Clone)]
pub struct CachedPreview {
    pub image: Arc<RenderImage>,
    pub logical_width: f32,
    pub logical_height: f32,
    pub missing_count: usize,
}

/// Immediate synchronous lookup status for a preview slot during UI render.
pub enum PreviewLookup {
    Ready(CachedPreview),
    Loading,
    Failed,
}

/// Extract `[r, g, b]` byte channels from a theme [`Tint`] without raw colour literals.
pub fn ink_channels_from_tint(tint: Tint) -> [u8; 3] {
    [
        ((tint.rgb >> 16) & 255) as u8,
        ((tint.rgb >> 8) & 255) as u8,
        (tint.rgb & 255) as u8,
    ]
}

struct RasterJob {
    generation: u64,
    key: PreviewKey,
    request: PreviewRequest,
}

pub struct CompletedJob {
    key: PreviewKey,
    result: Result<(CachedPreview, usize), String>,
}

struct WorkQueueInner {
    jobs: Vec<RasterJob>,
    shutdown: bool,
}

struct WorkQueue {
    state: Mutex<WorkQueueInner>,
    ready: Condvar,
}

impl WorkQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(WorkQueueInner {
                jobs: Vec::new(),
                shutdown: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, job: RasterJob) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.shutdown {
                return;
            }
            if guard.jobs.len() >= MAX_PENDING_JOBS {
                // Drop oldest queued request so newly visible items take priority.
                guard.jobs.remove(0);
            }
            guard.jobs.push(job);
            self.ready.notify_one();
        }
    }

    fn clear_stale(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.jobs.clear();
        }
    }

    fn remove_path(&self, normalized_path: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard
                .jobs
                .retain(|job| normalize_path_key(&job.key.face_id.path) != normalized_path);
        }
    }

    /// Pop the most recently requested job (LIFO) or block until work arrives / shutdown.
    fn pop_blocking(&self) -> Option<RasterJob> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if guard.shutdown {
                return None;
            }
            if let Some(job) = guard.jobs.pop() {
                return Some(job);
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }

    fn shutdown(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown = true;
            guard.jobs.clear();
            self.ready.notify_all();
        }
    }
}

struct CompletedInner {
    items: Vec<CompletedJob>,
    shutdown: bool,
}

/// Event-driven completion channel woken only when workers finish rasterizing (zero idle polling).
pub struct CompletedQueue {
    state: Mutex<CompletedInner>,
    ready: Condvar,
}

impl CompletedQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(CompletedInner {
                items: Vec::new(),
                shutdown: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, item: CompletedJob) {
        if let Ok(mut guard) = self.state.lock() {
            if guard.shutdown {
                return;
            }
            guard.items.push(item);
            self.ready.notify_one();
        }
    }

    /// Block with zero CPU usage until at least one completed preview arrives or shutdown occurs.
    pub fn wait_drain_blocking(&self) -> Option<Vec<CompletedJob>> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if !guard.items.is_empty() {
                return Some(std::mem::take(&mut guard.items));
            }
            if guard.shutdown {
                return None;
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }

    fn shutdown(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.shutdown = true;
            self.ready.notify_all();
        }
    }
}

/// Bounded LRU preview cache backed by a 2–4 thread pure-Rust rasterization worker pool.
pub struct PreviewCache {
    lru: BoundedRasterCache<PreviewKey, CachedPreview>,
    in_flight: HashSet<PreviewKey>,
    failed: HashSet<PreviewKey>,
    pending_drops: Vec<Arc<RenderImage>>,
    generation: Arc<AtomicU64>,
    work_queue: Arc<WorkQueue>,
    completed_queue: Arc<CompletedQueue>,
    workers: Vec<JoinHandle<()>>,
}

impl PreviewCache {
    /// Create a new preview cache with `max_bytes` byte budget and spawn 2–4 worker threads.
    pub fn new(max_bytes: usize) -> (Self, Arc<CompletedQueue>) {
        let worker_count = thread::available_parallelism()
            .map(|n| n.get().clamp(2, 4))
            .unwrap_or(2);

        let generation = Arc::new(AtomicU64::new(1));
        let work_queue = Arc::new(WorkQueue::new());
        let completed_queue = Arc::new(CompletedQueue::new());

        let mut workers = Vec::with_capacity(worker_count);
        for idx in 0..worker_count {
            let q = work_queue.clone();
            let done = completed_queue.clone();
            let generation_ref = generation.clone();
            let handle = thread::Builder::new()
                .name(format!("wfm-raster-{idx}"))
                .spawn(move || worker_loop(q, done, generation_ref))
                .expect("spawn raster worker thread");
            workers.push(handle);
        }

        let cache = Self {
            lru: BoundedRasterCache::new(max_bytes),
            in_flight: HashSet::new(),
            failed: HashSet::new(),
            pending_drops: Vec::new(),
            generation,
            work_queue,
            completed_queue: completed_queue.clone(),
            workers,
        };
        (cache, completed_queue)
    }

    /// Increment generation and cancel queued stale work (e.g. on slider drag, search/text edit, or theme switch).
    pub fn bump_generation(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.work_queue.clear_stale();
        self.in_flight.clear();
    }

    /// Look up a cached preview or enqueue a background rasterization job on miss.
    pub fn request_or_get(&mut self, request: PreviewRequest) -> PreviewLookup {
        let key = PreviewKey::from_request(&request);
        if let Some(hit) = self.lru.get(&key) {
            return PreviewLookup::Ready(hit.clone());
        }
        if self.failed.contains(&key) {
            return PreviewLookup::Failed;
        }
        if self.in_flight.insert(key.clone()) {
            let current_gen = self.generation.load(Ordering::Acquire);
            self.work_queue.push(RasterJob {
                generation: current_gen,
                key,
                request,
            });
        }
        PreviewLookup::Loading
    }

    /// Ingest a batch of worker completions on the UI thread, enforcing the LRU byte cap.
    pub fn ingest_completed(&mut self, batch: Vec<CompletedJob>) {
        for item in batch {
            self.in_flight.remove(&item.key);
            match item.result {
                Ok((preview, bytes)) => {
                    self.failed.remove(&item.key);
                    let evicted = self.lru.insert(item.key, preview, bytes);
                    for (_, old) in evicted {
                        self.pending_drops.push(old.image);
                    }
                }
                Err(_err) => {
                    if self.failed.len() >= MAX_FAILED_KEYS {
                        self.failed.clear();
                    }
                    self.failed.insert(item.key);
                }
            }
        }
    }

    /// Release GPU textures for all LRU-evicted `RenderImage` instances on the active window.
    pub fn drain_evicted(&mut self, window: &mut Window) {
        for image in self.pending_drops.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    /// Actively evict cached preview bitmaps, queued jobs, and underlying raw font bytes for `path`,
    /// scheduling any evicted `RenderImage` instances for deterministic GPU teardown.
    #[allow(dead_code)]
    pub fn evict_path(&mut self, path: &Path) -> usize {
        let target = normalize_path_key(path);
        global_font_bytes_cache().evict_path(path);
        self.work_queue.remove_path(&target);
        self.in_flight
            .retain(|k| normalize_path_key(&k.face_id.path) != target);
        self.failed
            .retain(|k| normalize_path_key(&k.face_id.path) != target);
        let evicted = self
            .lru
            .remove_where(|k| normalize_path_key(&k.face_id.path) == target);
        let count = evicted.len();
        for (_, old) in evicted {
            self.pending_drops.push(old.image);
        }
        count
    }

    /// Clear all cached preview bitmaps, queued jobs, and underlying raw font bytes.
    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.bump_generation();
        self.failed.clear();
        for (_, old) in self.lru.clear() {
            self.pending_drops.push(old.image);
        }
        global_font_bytes_cache().clear();
    }
}

impl Drop for PreviewCache {
    fn drop(&mut self) {
        self.work_queue.shutdown();
        self.completed_queue.shutdown();
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(queue: Arc<WorkQueue>, completed: Arc<CompletedQueue>, generation: Arc<AtomicU64>) {
    while let Some(job) = queue.pop_blocking() {
        // Skip stale jobs immediately without touching disk or rasterizer.
        if job.generation < generation.load(Ordering::Acquire) {
            continue;
        }

        let result = rasterize_to_render_image(&job.request);

        // Re-check generation after rasterization: still store valid bitmaps if we want,
        // or drop immediately if stale so slider drags don't churn the LRU cache.
        if job.generation < generation.load(Ordering::Acquire) {
            continue;
        }

        completed.push(CompletedJob {
            key: job.key,
            result,
        });
    }
}

fn rasterize_to_render_image(req: &PreviewRequest) -> Result<(CachedPreview, usize), String> {
    let dpi = req.dpi_scale.clamp(0.5, 4.0);
    let opts = RasterOptions {
        size_px: req.size_px.clamp(8.0, 96.0),
        dpi_scale: dpi,
        fg_rgba: [
            req.ink_channels[0],
            req.ink_channels[1],
            req.ink_channels[2],
            255,
        ],
        bg_rgba: [0, 0, 0, 0],
        max_width_px: Some(req.max_width_px.max(64)),
        padding_px: 4,
        line_height_ratio: 1.35,
        max_lines: Some(usize::from(req.max_lines.max(1))),
    };

    let bitmap = rasterize_face_file(&req.face_id, &req.text, &opts).map_err(|e| e.to_string())?;
    let byte_len = bitmap.byte_len();
    let logical_width = (bitmap.width as f32 / dpi).max(1.0);
    let logical_height = (bitmap.height as f32 / dpi).max(1.0);
    let missing_count = bitmap.missing_chars.len();

    // CRITICAL GPUI 0.13 FACT: RenderImage expects BGRA pixels inside image::RgbaImage.
    let bgra = bitmap.to_bgra();
    let img_buf = RgbaImage::from_raw(bitmap.width, bitmap.height, bgra)
        .ok_or_else(|| "failed to construct BGRA image buffer".to_owned())?;
    let frames = SmallVec::from_elem(Frame::new(img_buf), 1);
    let render_image = Arc::new(RenderImage::new(frames));

    Ok((
        CachedPreview {
            image: render_image,
            logical_width,
            logical_height,
            missing_count,
        },
        byte_len,
    ))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use font_core::model::FaceId;
    use font_core::test_fixtures::{TestFontSpec, build_ttf};
    use tempfile::TempDir;

    use super::{PreviewCache, PreviewLookup, PreviewRequest};

    #[test]
    fn worker_pool_rasterizes_bgra_and_tracks_lru_evictions_for_drop() {
        let tmp = TempDir::new().unwrap();
        let f1 = tmp.path().join("alpha.ttf");
        let f2 = tmp.path().join("beta.ttf");
        fs::write(
            &f1,
            build_ttf(&TestFontSpec::regular("Alpha").with_glyph_variant(0)),
        )
        .unwrap();
        fs::write(
            &f2,
            build_ttf(&TestFontSpec::regular("Beta").with_glyph_variant(1)),
        )
        .unwrap();

        let make_req = |path| PreviewRequest {
            face_id: FaceId { path, index: 0 },
            text: "Hello".into(),
            size_px: 24.0,
            dpi_scale: 1.0,
            ink_channels: [26, 26, 26],
            max_width_px: 240,
            max_lines: 1,
        };

        // Measure first bitmap byte size via a generous cache, then test strict eviction.
        let (mut warm, done_warm) = PreviewCache::new(1024 * 1024);
        assert!(matches!(
            warm.request_or_get(make_req(f1.clone())),
            PreviewLookup::Loading
        ));
        let batch = done_warm.wait_drain_blocking().unwrap();
        warm.ingest_completed(batch);
        let first_bytes = warm.lru.current_bytes();
        assert!(first_bytes > 0);
        assert!(matches!(
            warm.request_or_get(make_req(f1.clone())),
            PreviewLookup::Ready(_)
        ));

        // Cap cache to fit only one preview -> inserting the second must evict the first into pending_drops.
        let (mut tight, done_tight) = PreviewCache::new(first_bytes + 64);
        assert!(matches!(
            tight.request_or_get(make_req(f1.clone())),
            PreviewLookup::Loading
        ));
        let b1 = done_tight.wait_drain_blocking().unwrap();
        tight.ingest_completed(b1);
        assert_eq!(tight.pending_drops.len(), 0);

        assert!(matches!(
            tight.request_or_get(make_req(f2.clone())),
            PreviewLookup::Loading
        ));
        let b2 = done_tight.wait_drain_blocking().unwrap();
        tight.ingest_completed(b2);
        assert_eq!(tight.pending_drops.len(), 1);
        assert!(tight.lru.current_bytes() <= tight.lru.max_bytes());
    }

    #[test]
    fn preview_cache_shares_global_font_bytes_and_evict_path_releases_entries_without_file_lock() {
        use font_core::raster::global_font_bytes_cache;
        use font_core::test_fixtures::build_ttc;

        let tmp = TempDir::new().unwrap();
        let ttc_path = tmp.path().join("waterfall_suite.ttc");
        let moved_path = tmp.path().join("waterfall_suite_trashed.ttc");
        fs::write(
            &ttc_path,
            build_ttc(&[
                TestFontSpec::regular("Waterfall Suite")
                    .with_style("Regular", 400, false)
                    .with_glyph_variant(0),
                TestFontSpec::regular("Waterfall Suite")
                    .with_style("Bold", 700, false)
                    .with_glyph_variant(1),
            ]),
        )
        .unwrap();

        let (mut cache, done) = PreviewCache::new(8 * 1024 * 1024);
        let sizes = [18.0f32, 28.0, 42.0];
        let mut total_requests = 0usize;
        for index in [0u32, 1u32] {
            for size_px in sizes {
                total_requests += 1;
                let lookup = cache.request_or_get(PreviewRequest {
                    face_id: FaceId {
                        path: ttc_path.clone(),
                        index,
                    },
                    text: "Specimen Waterfall".into(),
                    size_px,
                    dpi_scale: 1.0,
                    ink_channels: [26, 26, 26],
                    max_width_px: 480,
                    max_lines: 1,
                });
                assert!(matches!(lookup, PreviewLookup::Loading));
            }
        }

        let mut completed_total = 0usize;
        while completed_total < total_requests {
            let batch = done.wait_drain_blocking().unwrap();
            completed_total += batch.len();
            cache.ingest_completed(batch);
        }

        assert_eq!(cache.lru.len(), total_requests);
        assert!(global_font_bytes_cache().contains_path(&ttc_path));

        // Evicting by path clears both PreviewCache bitmaps (queuing GPU texture drops)
        // and the underlying raw bytes in global_font_bytes_cache(), allowing immediate move on Windows.
        let evicted = cache.evict_path(&ttc_path);
        assert_eq!(evicted, total_requests);
        assert_eq!(cache.lru.len(), 0);
        assert_eq!(cache.lru.current_bytes(), 0);
        assert_eq!(cache.pending_drops.len(), total_requests);
        assert!(!global_font_bytes_cache().contains_path(&ttc_path));

        fs::rename(&ttc_path, &moved_path).unwrap();
        assert!(!ttc_path.exists());
        assert!(moved_path.is_file());
    }
}
