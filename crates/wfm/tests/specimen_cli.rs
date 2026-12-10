use std::fs;
use std::path::PathBuf;
use std::process::Command;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use font_core::model::Config;
use font_core::paths::DataRoot;
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf};
use serde_json::Value;
use tempfile::TempDir;

#[test]
fn cli_render_specimen_outputs_valid_png_base64_and_missing_glyph_notice() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-specimen-data");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    // Seed an ASCII-only TTF and a 2-face TTC inside the isolated Library/.
    let ascii_path = root.library_dir().join("AsciiFace.ttf");
    fs::write(
        &ascii_path,
        build_ttf(
            &TestFontSpec::regular("Ascii Specimen")
                .with_codepoints((b' ' as u16..=b'z' as u16).collect()),
        ),
    )
    .unwrap();

    let ttc_path = root.library_dir().join("Duo.ttc");
    fs::write(
        &ttc_path,
        build_ttc(&[
            TestFontSpec::regular("Duo Sans")
                .with_style("Regular", 400, false)
                .with_glyph_variant(0),
            TestFontSpec::regular("Duo Sans")
                .with_style("Bold", 700, false)
                .with_glyph_variant(1),
        ]),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // Index the isolated library first.
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(scan.status.success());

    // 1. Default output path (<data_root>/previews/<hash>.png) by --family + missing CJK glyphs.
    let out1 = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "render-specimen",
            "--json",
            "--family",
            "Ascii Specimen",
            "--text",
            "Hello 永和",
            "--size",
            "40",
            "--theme",
            "dark",
        ])
        .output()
        .unwrap();
    assert!(
        out1.status.success(),
        "render-specimen stderr: {}",
        String::from_utf8_lossy(&out1.stderr)
    );
    let j1: Value = serde_json::from_slice(&out1.stdout).unwrap();
    let png_path = PathBuf::from(j1["path"].as_str().unwrap());
    assert!(png_path.exists());
    assert!(png_path.starts_with(data_dir.join("previews")));
    let png_bytes = fs::read(&png_path).unwrap();
    assert_eq!(&png_bytes[..8], b"\x89PNG\r\n\x1a\n");
    assert!(j1["width"].as_u64().unwrap() > 20);
    assert!(j1["height"].as_u64().unwrap() > 20);
    assert_eq!(j1["family"], "Ascii Specimen");
    assert_eq!(j1["style"], "Regular");
    assert_eq!(j1["missing_chars"], serde_json::json!(["永", "和"]));
    assert!(j1["coverage_note"].as_str().unwrap().contains("missing"));
    assert!(j1.get("base64").is_none());

    // 2. Explicit --output + --include-base64 + exact TTC --face-path & --face-index 1.
    let custom_out = tmp.path().join("custom/duo_bold.png");
    let out2 = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "render-specimen",
            "--json",
            "--face-path",
            ttc_path.to_str().unwrap(),
            "--face-index",
            "1",
            "--text",
            "BoldCheck",
            "--size",
            "32",
            "--theme",
            "oled",
            "--output",
            custom_out.to_str().unwrap(),
            "--include-base64",
        ])
        .output()
        .unwrap();
    assert!(
        out2.status.success(),
        "render-specimen #2 stderr: {}",
        String::from_utf8_lossy(&out2.stderr)
    );
    let j2: Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(PathBuf::from(j2["path"].as_str().unwrap()), custom_out);
    assert_eq!(j2["style"], "Bold");
    assert_eq!(j2["face_id"]["index"], 1);
    assert_eq!(j2["missing_chars"], serde_json::json!([]));
    let b64 = j2["base64"].as_str().unwrap();
    let decoded = BASE64_STANDARD.decode(b64).unwrap();
    assert_eq!(&decoded[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(decoded, fs::read(&custom_out).unwrap());

    // 3. Corrupt font file -> structured JSON error.
    let corrupt_path = tmp.path().join("broken.ttf");
    fs::write(&corrupt_path, b"not a valid font").unwrap();
    let out3 = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "render-specimen",
            "--json",
            "--face-path",
            corrupt_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!out3.status.success());
    let j3: Value = serde_json::from_slice(&out3.stderr).unwrap();
    assert_eq!(j3["ok"], false);
    assert_eq!(j3["error"]["code"], "raster_error");
}
