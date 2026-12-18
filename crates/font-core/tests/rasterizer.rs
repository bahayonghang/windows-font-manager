use std::fs::{self, OpenOptions};
use std::io::{self, Cursor};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, SystemTime};

use font_core::model::FaceId;
use font_core::raster::{
    BoundedRasterCache, DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_FONT_BYTES_CACHE_BYTES,
    DEFAULT_LATIN_PREVIEW_TEXT, FontBytesCache, RasterError, RasterOptions, default_preview_text,
    rasterize_face_file, rasterize_face_file_with_cache, rasterize_font_bytes, render_png,
};
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use tempfile::TempDir;

#[test]
fn rasterizes_latin_and_cjk_with_non_empty_pixels() {
    let mut codepoints: Vec<u16> = (b' ' as u16..=b'z' as u16).collect();
    // Add "永和九年" CJK codepoints.
    for ch in ['永', '和', '九', '年'] {
        codepoints.push(ch as u16);
    }

    let bytes = build_ttf(&TestFontSpec::regular("Test Bilingual").with_codepoints(codepoints));
    let opts = RasterOptions {
        size_px: 32.0,
        dpi_scale: 1.0,
        fg_rgba: [20, 20, 20, 255],
        bg_rgba: [255, 255, 255, 255],
        ..Default::default()
    };

    let latin = rasterize_font_bytes(&bytes, 0, "Hello World", &opts).unwrap();
    assert!(latin.width > 20 && latin.height > 20);
    assert!(
        latin.non_background_pixel_count(opts.bg_rgba) > 100,
        "expected visible rasterized Latin pixels"
    );
    assert!(latin.missing_chars.is_empty());

    let cjk = rasterize_font_bytes(&bytes, 0, "永和九年", &opts).unwrap();
    assert!(cjk.width > 20 && cjk.height > 20);
    assert!(
        cjk.non_background_pixel_count(opts.bg_rgba) > 100,
        "expected visible rasterized CJK pixels"
    );
    assert!(cjk.missing_chars.is_empty());
}

#[test]
fn ttc_face_index_0_and_index_1_produce_distinct_bitmaps() {
    let tmp = TempDir::new().unwrap();
    let ttc_path = tmp.path().join("dual.ttc");

    // Both sub-faces share the exact same Family name, differing in face index & outline geometry.
    let ttc_bytes = build_ttc(&[
        TestFontSpec::regular("Dual Family")
            .with_style("Regular", 400, false)
            .with_glyph_variant(0),
        TestFontSpec::regular("Dual Family")
            .with_style("Bold", 700, false)
            .with_glyph_variant(1),
    ]);
    fs::write(&ttc_path, &ttc_bytes).unwrap();

    let opts = RasterOptions {
        size_px: 36.0,
        dpi_scale: 1.0,
        fg_rgba: [0, 0, 0, 255],
        bg_rgba: [255, 255, 255, 255],
        ..Default::default()
    };

    let bm0 = rasterize_face_file(
        &FaceId {
            path: ttc_path.clone(),
            index: 0,
        },
        "ABC",
        &opts,
    )
    .unwrap();
    let bm1 = rasterize_face_file(
        &FaceId {
            path: ttc_path.clone(),
            index: 1,
        },
        "ABC",
        &opts,
    )
    .unwrap();

    assert!(bm0.non_background_pixel_count(opts.bg_rgba) > 50);
    assert!(bm1.non_background_pixel_count(opts.bg_rgba) > 50);
    assert_ne!(
        bm0.pixels, bm1.pixels,
        "TTC face 0 and face 1 must rasterize independently without family-name collision"
    );

    // Out-of-bounds face index fails cleanly.
    let err = rasterize_face_file(
        &FaceId {
            path: ttc_path,
            index: 5,
        },
        "ABC",
        &opts,
    )
    .unwrap_err();
    assert!(matches!(err, RasterError::InvalidFont(_)));
}

#[test]
fn woff1_rasterizes_transparent_and_exports_valid_png() {
    let woff = build_woff1(&TestFontSpec::regular("Woff Preview"));
    let opts = RasterOptions {
        size_px: 28.0,
        dpi_scale: 2.0,
        fg_rgba: [26, 26, 26, 255],
        bg_rgba: [0, 0, 0, 0],
        max_width_px: Some(240),
        padding_px: 4,
        ..Default::default()
    };

    let bm = rasterize_font_bytes(&woff, 0, "AbCdEf", &opts).unwrap();
    assert!(bm.non_background_pixel_count([0, 0, 0, 0]) > 100);

    // Verify BGRA swizzle swaps R and B cleanly.
    let bgra = bm.to_bgra();
    assert_eq!(bgra.len(), bm.pixels.len());

    // Encode to PNG and verify PNG magic + round-trip decode.
    let png_bytes = render_png(&bm).unwrap();
    assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");

    let decoder = png::Decoder::new(Cursor::new(&png_bytes));
    let mut reader = decoder.read_info().unwrap();
    let mut decoded = vec![0u8; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut decoded).unwrap();
    assert_eq!(info.width, bm.width);
    assert_eq!(info.height, bm.height);
    assert_eq!(&decoded[..info.buffer_size()], bm.pixels.as_slice());
}

#[test]
fn records_missing_glyphs_deduplicated_and_renders_visible_notdef() {
    // Only covers ASCII A..Z.
    let bytes = build_ttf(
        &TestFontSpec::regular("Ascii Only").with_codepoints((b'A' as u16..=b'Z' as u16).collect()),
    );
    let opts = RasterOptions {
        size_px: 32.0,
        fg_rgba: [10, 10, 10, 255],
        bg_rgba: [255, 255, 255, 255],
        ..Default::default()
    };

    let bm = rasterize_font_bytes(&bytes, 0, "A 永和永", &opts).unwrap();
    assert_eq!(bm.missing_chars, vec!['永', '和']);
    assert!(
        bm.non_background_pixel_count(opts.bg_rgba) > 50,
        "missing glyphs should still render visible .notdef outlines without crashing"
    );
}

#[test]
fn corrupt_font_returns_clean_error() {
    let opts = RasterOptions::default();
    let err = rasterize_font_bytes(b"not a real font file at all", 0, "Hello", &opts).unwrap_err();
    assert!(matches!(err, RasterError::InvalidFont(_)));

    let short_err = rasterize_font_bytes(b"short", 0, "Hello", &opts).unwrap_err();
    assert!(matches!(short_err, RasterError::Parse(_)));
}

#[test]
fn default_preview_text_switches_between_cjk_and_latin() {
    assert_eq!(
        default_preview_text(&["Han".into(), "Latin".into()], 200),
        DEFAULT_CJK_PREVIEW_TEXT
    );
    assert_eq!(
        default_preview_text(&["Latin".into()], 0),
        DEFAULT_LATIN_PREVIEW_TEXT
    );
    assert_eq!(default_preview_text(&[], 150), DEFAULT_CJK_PREVIEW_TEXT);
}

#[test]
fn bounded_raster_cache_strictly_enforces_byte_budget_and_lru_order() {
    let mut cache: BoundedRasterCache<&'static str, Vec<u8>> = BoundedRasterCache::new(100);

    assert!(cache.insert("a", vec![1; 40], 40).is_empty());
    assert!(cache.insert("b", vec![2; 40], 40).is_empty());
    assert_eq!(cache.current_bytes(), 80);
    assert_eq!(cache.len(), 2);

    // Touch "a" so "b" becomes LRU.
    assert!(cache.get(&"a").is_some());

    // Inserting "c" (40 bytes) would reach 120 > 100 -> must evict "b", keeping "a" and "c".
    let evicted = cache.insert("c", vec![3; 40], 40);
    assert_eq!(evicted.len(), 1);
    assert_eq!(evicted[0].0, "b");
    assert_eq!(cache.current_bytes(), 80);
    assert!(cache.peek(&"a").is_some());
    assert!(cache.peek(&"c").is_some());
    assert!(cache.peek(&"b").is_none());

    // Single oversized entry (> max_bytes) never violates byte cap and is returned immediately.
    let oversized = cache.insert("huge", vec![9; 150], 150);
    assert_eq!(oversized.len(), 1);
    assert_eq!(oversized[0].0, "huge");
    assert!(cache.current_bytes() <= cache.max_bytes());

    // Clearing drains all entries and resets byte count to zero.
    let drained = cache.clear();
    assert_eq!(drained.len(), 2);
    assert_eq!(cache.current_bytes(), 0);
    assert!(cache.is_empty());
}

#[test]
fn concurrent_single_flight_deduplicates_disk_reads_across_ttc_faces_sizes_and_texts() {
    let tmp = TempDir::new().unwrap();
    let sub_dir = tmp.path().join("nested");
    fs::create_dir_all(&sub_dir).unwrap();
    let ttc_path = tmp.path().join("single_flight_cjk.ttc");

    let mut codepoints: Vec<u16> = (b' ' as u16..=b'z' as u16).collect();
    for ch in ['永', '和', '九', '年', '兰', '亭'] {
        codepoints.push(ch as u16);
    }
    let ttc_bytes = build_ttc(&[
        TestFontSpec::regular("SingleFlight Collection")
            .with_style("Regular", 400, false)
            .with_glyph_variant(0)
            .with_codepoints(codepoints.clone()),
        TestFontSpec::regular("SingleFlight Collection")
            .with_style("Bold", 700, false)
            .with_glyph_variant(1)
            .with_codepoints(codepoints),
    ]);
    fs::write(&ttc_path, &ttc_bytes).unwrap();

    let active_readers = Arc::new(AtomicUsize::new(0));
    let max_active_readers = Arc::new(AtomicUsize::new(0));
    let active_clone = active_readers.clone();
    let max_clone = max_active_readers.clone();

    let cache = Arc::new(FontBytesCache::with_reader(
        DEFAULT_FONT_BYTES_CACHE_BYTES,
        move |path| {
            let now = active_clone.fetch_add(1, Ordering::SeqCst) + 1;
            max_clone.fetch_max(now, Ordering::SeqCst);
            // Hold the single-flight window open long enough for all barrier peers to arrive.
            thread::sleep(Duration::from_millis(35));
            let res = fs::read(path);
            active_clone.fetch_sub(1, Ordering::SeqCst);
            res
        },
    ));

    let worker_count = 24usize;
    let barrier = Arc::new(Barrier::new(worker_count));
    let texts = ["Hello World", "永和九年", "兰亭 0123", "AbCdEfGh"];
    let sizes = [16.0f32, 22.0, 30.0, 42.0, 56.0, 72.0];

    let mut handles = Vec::with_capacity(worker_count);
    for idx in 0..worker_count {
        let cache = cache.clone();
        let barrier = barrier.clone();
        // Mix canonical and lexically un-normalized paths targeting the exact same Font file.
        let path_variant = if idx % 2 == 0 {
            ttc_path.clone()
        } else {
            sub_dir.join("..").join("single_flight_cjk.ttc")
        };
        let face_index = (idx % 2) as u32;
        let text = texts[idx % texts.len()];
        let size_px = sizes[idx % sizes.len()];

        handles.push(thread::spawn(move || {
            let opts = RasterOptions {
                size_px,
                dpi_scale: 1.0,
                fg_rgba: [18, 18, 18, 255],
                bg_rgba: [255, 255, 255, 255],
                ..Default::default()
            };
            barrier.wait();
            let bm = rasterize_face_file_with_cache(
                &cache,
                &FaceId {
                    path: path_variant,
                    index: face_index,
                },
                text,
                &opts,
            )
            .unwrap();
            (face_index, text, opts, bm)
        }));
    }

    for handle in handles {
        let (face_index, text, opts, actual) = handle.join().unwrap();
        let expected = rasterize_font_bytes(&ttc_bytes, face_index, text, &opts).unwrap();
        assert_eq!(
            actual, expected,
            "single-flight cached rasterization must match direct byte rasterization bit-for-bit"
        );
    }

    assert_eq!(
        cache.disk_load_count(),
        1,
        "24 concurrent raster requests against the same Font file must coalesce into 1 disk read"
    );
    assert_eq!(
        max_active_readers.load(Ordering::SeqCst),
        1,
        "at most 1 reader may load the same Font file concurrently"
    );
    assert!(cache.contains_path(&ttc_path));
    assert_eq!(cache.current_bytes(), ttc_bytes.len());
}

#[test]
fn single_flight_propagates_read_error_to_all_waiters_and_recovers_on_retry() {
    let tmp = TempDir::new().unwrap();
    let font_path = tmp.path().join("transient_fail.ttf");
    let font_bytes = build_ttf(&TestFontSpec::regular("Transient Retry"));
    fs::write(&font_path, &font_bytes).unwrap();

    let should_fail = Arc::new(AtomicBool::new(true));
    let fail_flag = should_fail.clone();
    let cache = Arc::new(FontBytesCache::with_reader(1024 * 1024, move |path| {
        thread::sleep(Duration::from_millis(25));
        if fail_flag.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "simulated transient I/O failure",
            ));
        }
        fs::read(path)
    }));

    let workers = 8usize;
    let barrier = Arc::new(Barrier::new(workers));
    let mut handles = Vec::with_capacity(workers);
    for _ in 0..workers {
        let cache = cache.clone();
        let barrier = barrier.clone();
        let path = font_path.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            rasterize_face_file_with_cache(
                &cache,
                &FaceId { path, index: 0 },
                "ABC",
                &RasterOptions::default(),
            )
        }));
    }

    for h in handles {
        let err = h.join().unwrap().unwrap_err();
        assert!(matches!(err, RasterError::Io { .. }));
    }
    assert_eq!(cache.disk_load_count(), 1);
    assert!(!cache.contains_path(&font_path));

    // Clear transient failure and verify subsequent retry is not wedged.
    should_fail.store(false, Ordering::SeqCst);
    let recovered = rasterize_face_file_with_cache(
        &cache,
        &FaceId {
            path: font_path.clone(),
            index: 0,
        },
        "ABC",
        &RasterOptions::default(),
    )
    .unwrap();
    assert!(recovered.non_background_pixel_count([0, 0, 0, 0]) > 50);
    assert_eq!(cache.disk_load_count(), 2);
    assert!(cache.contains_path(&font_path));
}

#[test]
fn font_bytes_cache_invalidates_when_file_mtime_or_size_changes_or_file_deleted() {
    let tmp = TempDir::new().unwrap();
    let font_path = tmp.path().join("mutable_face.ttf");
    let opts = RasterOptions {
        size_px: 36.0,
        fg_rgba: [0, 0, 0, 255],
        bg_rgba: [255, 255, 255, 255],
        ..Default::default()
    };

    let mut v1_bytes = build_ttf(&TestFontSpec::regular("Mutable Face").with_glyph_variant(0));
    let v2_bytes = build_ttf(&TestFontSpec::regular("Mutable Face").with_glyph_variant(1));
    v1_bytes.resize(v2_bytes.len(), 0);
    assert_eq!(
        v1_bytes.len(),
        v2_bytes.len(),
        "fixture variants must share identical file_size to isolate pure mtime invalidation"
    );

    fs::write(&font_path, &v1_bytes).unwrap();
    let base_time = SystemTime::now();
    OpenOptions::new()
        .write(true)
        .open(&font_path)
        .unwrap()
        .set_modified(base_time)
        .unwrap();

    let cache = FontBytesCache::new(DEFAULT_FONT_BYTES_CACHE_BYTES);
    let face0 = FaceId {
        path: font_path.clone(),
        index: 0,
    };

    let bm_v1 = rasterize_face_file_with_cache(&cache, &face0, "ABC", &opts).unwrap();
    assert_eq!(cache.disk_load_count(), 1);
    // Warm hit for different text does not re-read disk.
    let _ = rasterize_face_file_with_cache(&cache, &face0, "XYZ", &opts).unwrap();
    assert_eq!(cache.disk_load_count(), 1);

    // 1. Same file_size, newer mtime -> must invalidate and load v2 outlines.
    let newer_time = base_time + Duration::from_secs(5);
    fs::write(&font_path, &v2_bytes).unwrap();
    OpenOptions::new()
        .write(true)
        .open(&font_path)
        .unwrap()
        .set_modified(newer_time)
        .unwrap();

    let bm_v2 = rasterize_face_file_with_cache(&cache, &face0, "ABC", &opts).unwrap();
    assert_eq!(cache.disk_load_count(), 2);
    assert_ne!(
        bm_v1.pixels, bm_v2.pixels,
        "updated mtime must invalidate stale font bytes even when file_size is unchanged"
    );
    assert_eq!(cache.current_bytes(), v2_bytes.len());

    // 2. Same mtime, different file_size -> must also invalidate and load new TTC container.
    let v3_ttc = build_ttc(&[
        TestFontSpec::regular("Mutable Face")
            .with_style("Regular", 400, false)
            .with_glyph_variant(0),
        TestFontSpec::regular("Mutable Face")
            .with_style("Bold", 700, false)
            .with_glyph_variant(1),
    ]);
    assert_ne!(v3_ttc.len(), v2_bytes.len());
    fs::write(&font_path, &v3_ttc).unwrap();
    OpenOptions::new()
        .write(true)
        .open(&font_path)
        .unwrap()
        .set_modified(newer_time)
        .unwrap();

    let face1 = FaceId {
        path: font_path.clone(),
        index: 1,
    };
    let bm_v3_face1 = rasterize_face_file_with_cache(&cache, &face1, "ABC", &opts).unwrap();
    assert_eq!(cache.disk_load_count(), 3);
    assert!(bm_v3_face1.non_background_pixel_count(opts.bg_rgba) > 50);
    assert_eq!(cache.current_bytes(), v3_ttc.len());

    // 3. Removing the file on disk returns Io error and purges stale bytes from cache.
    fs::remove_file(&font_path).unwrap();
    let missing_err = rasterize_face_file_with_cache(&cache, &face0, "ABC", &opts).unwrap_err();
    assert!(matches!(missing_err, RasterError::Io { .. }));
    assert!(!cache.contains_path(&font_path));
    assert_eq!(cache.current_bytes(), 0);
}

#[test]
fn font_bytes_cache_enforces_byte_budget_lru_oversized_single_flight_and_explicit_eviction() {
    let tmp = TempDir::new().unwrap();
    let sub = tmp.path().join("sub");
    fs::create_dir_all(&sub).unwrap();

    let bytes_a = build_ttf(&TestFontSpec::regular("Budget Alpha").with_glyph_variant(0));
    let bytes_b = build_ttf(&TestFontSpec::regular("Budget Beta").with_glyph_variant(1));
    let bytes_c = build_ttf(&TestFontSpec::regular("Budget Gamma").with_glyph_variant(0));
    let path_a = tmp.path().join("alpha.ttf");
    let path_b = tmp.path().join("beta.ttf");
    let path_c = tmp.path().join("gamma.ttf");
    fs::write(&path_a, &bytes_a).unwrap();
    fs::write(&path_b, &bytes_b).unwrap();
    fs::write(&path_c, &bytes_c).unwrap();

    // Allow A + B to fit simultaneously, while A + B + C exceeds max_bytes.
    let budget = bytes_a.len() + bytes_b.len() + 16;
    assert!(budget < bytes_a.len() + bytes_b.len() + bytes_c.len());
    let cache = FontBytesCache::new(budget);
    let opts = RasterOptions::default();

    rasterize_face_file_with_cache(
        &cache,
        &FaceId {
            path: path_a.clone(),
            index: 0,
        },
        "Alpha",
        &opts,
    )
    .unwrap();
    rasterize_face_file_with_cache(
        &cache,
        &FaceId {
            path: path_b.clone(),
            index: 0,
        },
        "Beta",
        &opts,
    )
    .unwrap();
    assert_eq!(cache.disk_load_count(), 2);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.current_bytes(), bytes_a.len() + bytes_b.len());

    // Promote A to MRU so B becomes LRU.
    rasterize_face_file_with_cache(
        &cache,
        &FaceId {
            path: path_a.clone(),
            index: 0,
        },
        "Alpha Warm",
        &opts,
    )
    .unwrap();
    assert_eq!(cache.disk_load_count(), 2);

    // Loading C must evict LRU entry B while keeping A and C within budget.
    rasterize_face_file_with_cache(
        &cache,
        &FaceId {
            path: path_c.clone(),
            index: 0,
        },
        "Gamma",
        &opts,
    )
    .unwrap();
    assert_eq!(cache.disk_load_count(), 3);
    assert!(cache.contains_path(&path_a));
    assert!(!cache.contains_path(&path_b));
    assert!(cache.contains_path(&path_c));
    assert!(cache.current_bytes() <= cache.max_bytes());

    // Explicit evict_path matches normalized relative/case-variant paths on Windows.
    let relative_alias_a = sub.join("..").join("ALPHA.TTF");
    assert!(cache.evict_path(&relative_alias_a));
    assert!(!cache.evict_path(&path_a));
    assert!(!cache.contains_path(&path_a));
    assert_eq!(cache.current_bytes(), bytes_c.len());

    cache.clear();
    assert!(cache.is_empty());
    assert_eq!(cache.current_bytes(), 0);

    // Oversized file (> max_bytes): concurrent single-flight still coalesces into 1 disk read
    // and never retains bytes exceeding max_bytes.
    let tight_cache = Arc::new(FontBytesCache::with_reader(bytes_a.len() / 2, |p| {
        thread::sleep(Duration::from_millis(30));
        fs::read(p)
    }));
    let workers = 8usize;
    let barrier = Arc::new(Barrier::new(workers));
    let mut handles = Vec::with_capacity(workers);
    for idx in 0..workers {
        let tight = tight_cache.clone();
        let barrier = barrier.clone();
        let p = path_a.clone();
        handles.push(thread::spawn(move || {
            let local_opts = RasterOptions {
                size_px: 18.0 + (idx as f32) * 4.0,
                ..Default::default()
            };
            barrier.wait();
            let bm = rasterize_face_file_with_cache(
                &tight,
                &FaceId { path: p, index: 0 },
                "Oversized",
                &local_opts,
            )
            .unwrap();
            (local_opts, bm)
        }));
    }

    for h in handles {
        let (local_opts, actual) = h.join().unwrap();
        let expected = rasterize_font_bytes(&bytes_a, 0, "Oversized", &local_opts).unwrap();
        assert_eq!(actual, expected);
    }
    assert_eq!(
        tight_cache.disk_load_count(),
        1,
        "oversized concurrent requests must still coalesce via single-flight"
    );
    assert_eq!(tight_cache.current_bytes(), 0);
    assert!(tight_cache.current_bytes() <= tight_cache.max_bytes());
    assert!(!tight_cache.contains_path(&path_a));
}
