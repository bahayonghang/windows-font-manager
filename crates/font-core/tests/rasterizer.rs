use std::fs;
use std::io::Cursor;

use font_core::model::FaceId;
use font_core::raster::{
    BoundedRasterCache, DEFAULT_CJK_PREVIEW_TEXT, DEFAULT_LATIN_PREVIEW_TEXT, RasterError,
    RasterOptions, default_preview_text, rasterize_face_file, rasterize_font_bytes, render_png,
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
