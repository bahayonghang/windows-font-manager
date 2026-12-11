use std::fs;
use std::process::Command;

use font_core::model::Config;
use font_core::paths::DataRoot;
use font_core::test_fixtures::{TestFontSpec, build_ttc, build_ttf, build_woff1};
use serde_json::Value;
use tempfile::TempDir;

fn neutral_spec(family: &str) -> TestFontSpec {
    let mut s = TestFontSpec::regular(family);
    s.copyright = None;
    s.license_text = None;
    s.license_url = None;
    s.manufacturer = None;
    s
}

#[test]
fn cli_query_filters_sorts_license_coverage_override_and_error_handling() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("wfm-query-cli");
    let root = DataRoot::new(data_dir.clone(), true);
    let mut cfg: Config = root.ensure_initialized().unwrap();
    cfg.system.scan_system_fonts = false;
    cfg.system.scan_user_fonts = false;
    root.save_config(&cfg).unwrap();

    // Seed 3 distinct font subdirectories inside the isolated Library/.
    let dir_cjk = root.library_dir().join("LanTingCjk");
    let dir_var = root.library_dir().join("FlexVar");
    let dir_unk = root.library_dir().join("MysteryFace");
    for d in [&dir_cjk, &dir_var, &dir_unk] {
        fs::create_dir_all(d).unwrap();
    }

    // 1. LanTingCjk (.ttc, 2 faces, FreeCommercial via OFL.txt, CJK chars, vert+liga)
    let mut lt_reg = neutral_spec("LanTing Sans")
        .with_localized_family("兰亭测试体")
        .with_codepoints(vec![b'A' as u16, '永' as u16, '和' as u16, '龘' as u16])
        .with_gsub_features(vec![*b"liga", *b"vert"]);
    lt_reg.postscript_name = Some("LanTingCJK-Regular".into());
    let mut lt_bold = neutral_spec("LanTing Sans")
        .with_style("Bold", 700, false)
        .with_codepoints(vec![b'A' as u16, '九' as u16, '年' as u16])
        .with_gsub_features(vec![*b"tnum"]);
    lt_bold.postscript_name = Some("LanTingCJK-Bold".into());
    fs::write(dir_cjk.join("LanTing.ttc"), build_ttc(&[lt_reg, lt_bold])).unwrap();
    fs::write(dir_cjk.join("OFL.txt"), "SIL Open Font License 1.1").unwrap();

    // 2. FlexVar (.woff, 1 variable face, FreePersonal via sibling README, Cyrillic+Latin, smcp)
    let mut flex_cp: Vec<u16> = (b'A' as u16..=b'Z' as u16).collect();
    flex_cp.extend(0x0410u16..=0x041Fu16);
    let mut flex = neutral_spec("Flex Variable")
        .with_variable(true)
        .with_codepoints(flex_cp)
        .with_gsub_features(vec![*b"smcp"]);
    flex.postscript_name = Some("FlexVar-VF".into());
    fs::write(dir_var.join("Flex.woff"), build_woff1(&flex)).unwrap();
    fs::write(dir_var.join("README.md"), "Free for Personal Use Only").unwrap();

    // 3. MysteryFace (.ttf, 1 face, Unknown license)
    fs::write(
        dir_unk.join("Mystery.ttf"),
        build_ttf(&neutral_spec("Mystery Serif")),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_wfm");

    // Scan
    let scan = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["scan", "--json"])
        .output()
        .unwrap();
    assert!(
        scan.status.success(),
        "scan stderr: {}",
        String::from_utf8_lossy(&scan.stderr)
    );

    // 1. list-families --json returns coverage with classified + unclassified == faces
    let all = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-families", "--json", "--sort", "faces_desc"])
        .output()
        .unwrap();
    assert!(all.status.success());
    let all_json: Value = serde_json::from_slice(&all.stdout).unwrap();
    assert_eq!(all_json["total"], 3);
    assert_eq!(all_json["items"][0]["family"], "LanTing Sans");
    assert_eq!(all_json["coverage"]["faces"], 4);
    assert_eq!(all_json["coverage"]["classified"], 3);
    assert_eq!(all_json["coverage"]["unclassified"], 1);

    // 2. --license free aggregate alias matches both FreeCommercial and FreePersonal
    let free = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "list-families",
            "--json",
            "--license",
            "free",
            "--sort",
            "name_desc",
        ])
        .output()
        .unwrap();
    assert!(free.status.success());
    let free_json: Value = serde_json::from_slice(&free.stdout).unwrap();
    assert_eq!(free_json["total"], 2);
    assert_eq!(free_json["items"][0]["family"], "LanTing Sans");
    assert_eq!(free_json["items"][1]["family"], "Flex Variable");
    assert_eq!(free_json["coverage"]["faces"], 3);
    assert_eq!(free_json["coverage"]["classified"], 3);
    assert_eq!(free_json["coverage"]["unclassified"], 0);

    // 3. Combinable filters: --format woff --variable --script cyrillic --opentype-feature smcp --search FlexVar-VF
    let combo = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "list-families",
            "--json",
            "--scope",
            "recent_imports",
            "--format",
            "woff",
            "--variable",
            "--script",
            "cyrillic",
            "--opentype-feature",
            "SMCP",
            "--search",
            "flexvar-vf",
        ])
        .output()
        .unwrap();
    assert!(combo.status.success());
    let combo_json: Value = serde_json::from_slice(&combo.stdout).unwrap();
    assert_eq!(combo_json["total"], 1);
    assert_eq!(combo_json["items"][0]["family"], "Flex Variable");

    // 4. --contains-chars multi-char rare CJK precision across family union cmap
    let chars_hit = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "list-families",
            "--json",
            "--contains-chars",
            "永 和 九 年 龘",
            "--script",
            "CJK",
        ])
        .output()
        .unwrap();
    assert!(chars_hit.status.success());
    let chars_json: Value = serde_json::from_slice(&chars_hit.stdout).unwrap();
    assert_eq!(chars_json["total"], 1);
    assert_eq!(chars_json["items"][0]["family"], "LanTing Sans");

    // 5. list-faces --json supports all filters and returns face-level coverage
    let faces = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "list-faces",
            "--json",
            "--license",
            "free_commercial",
            "--opentype-feature",
            "tnum",
        ])
        .output()
        .unwrap();
    assert!(faces.status.success());
    let faces_json: Value = serde_json::from_slice(&faces.stdout).unwrap();
    assert_eq!(faces_json["total"], 1);
    assert_eq!(faces_json["items"][0]["style"], "Bold");
    assert_eq!(faces_json["coverage"]["faces"], 1);
    assert_eq!(faces_json["coverage"]["classified"], 1);
    assert_eq!(faces_json["coverage"]["unclassified"], 0);

    // 6. Manual license override + clear revert via CLI
    let set_ov = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "set-license",
            "--family",
            "Mystery Serif",
            "--verdict",
            "paid",
            "--reason",
            "Bought desktop seat",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(set_ov.status.success());
    let ov_json: Value = serde_json::from_slice(&set_ov.stdout).unwrap();
    assert_eq!(ov_json["verdict"], "paid");
    assert_eq!(ov_json["source"], "manual_override");

    let clear_ov = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args([
            "set-license",
            "--family",
            "Mystery Serif",
            "--clear",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(clear_ov.status.success());
    let clear_json: Value = serde_json::from_slice(&clear_ov.stdout).unwrap();
    assert_eq!(clear_json["verdict"], "unknown");

    // 7. Unknown enum values -> non-zero exit + structured JSON error listing all valid values
    let bad_lic = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-families", "--json", "--license", "not_a_license"])
        .output()
        .unwrap();
    assert!(!bad_lic.status.success());
    let bad_lic_json: Value = serde_json::from_slice(&bad_lic.stderr).unwrap();
    assert_eq!(bad_lic_json["ok"], false);
    assert_eq!(bad_lic_json["error"]["code"], "invalid_argument");
    let lic_msg = bad_lic_json["error"]["message"].as_str().unwrap();
    for v in [
        "free",
        "free_commercial",
        "free_personal",
        "paid",
        "unknown",
    ] {
        assert!(lic_msg.contains(v), "missing {v} in {lic_msg}");
    }

    let bad_fmt = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-faces", "--json", "--format", "woff2"])
        .output()
        .unwrap();
    assert!(!bad_fmt.status.success());
    let bad_fmt_json: Value = serde_json::from_slice(&bad_fmt.stderr).unwrap();
    let fmt_msg = bad_fmt_json["error"]["message"].as_str().unwrap();
    for v in ["ttf", "otf", "ttc", "otc", "woff"] {
        assert!(fmt_msg.contains(v), "missing {v} in {fmt_msg}");
    }

    let bad_sort = Command::new(bin)
        .env("WFM_DATA_DIR", &data_dir)
        .args(["list-families", "--json", "--sort", "bogus_sort"])
        .output()
        .unwrap();
    assert!(!bad_sort.status.success());
    let bad_sort_json: Value = serde_json::from_slice(&bad_sort.stderr).unwrap();
    let sort_msg = bad_sort_json["error"]["message"].as_str().unwrap();
    for v in [
        "name_asc",
        "name_desc",
        "faces_desc",
        "recent_desc",
        "active_first",
    ] {
        assert!(sort_msg.contains(v), "missing {v} in {sort_msg}");
    }
}
