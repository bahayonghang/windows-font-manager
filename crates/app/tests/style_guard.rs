//! Style guard: keeps tokens, typography and Mica-safe overlays in one place.
//!
//! Walks `src/**/*.rs`, ignores everything after `#[cfg(test)]`, and fails on:
//! - colour literals outside `src/theme.rs`
//! - `text_size(` or font-family string literals outside `src/theme.rs`
//! - `FontWeight::MEDIUM` anywhere (collapses on stock DirectWrite + CJK faces)
//! - `.dropdown_menu(` anywhere (library menu hard-codes a shadow that halos on Mica)
//! - `Tooltip::new(` anywhere (use `overlays::flat_tooltip` instead)
//! - `.shadow_sm(`/`.shadow_md(`/`.shadow_lg(`/`.shadow_xl(`/`.shadow_2xl(` anywhere (no drop shadows on Mica)

use std::fs;
use std::path::{Path, PathBuf};

const TOKEN_MODULE: &str = "theme.rs";

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read src dir") {
        let path = entry.expect("dir entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Production code only: everything before the first `#[cfg(test)]`.
fn production_source(path: &Path) -> String {
    let text = fs::read_to_string(path).expect("read source");
    match text.find("#[cfg(test)]") {
        Some(i) => text[..i].to_owned(),
        None => text,
    }
}

fn has_hex_colour(line: &str) -> bool {
    let bytes = line.as_bytes();
    let hex_run = |start: usize| {
        bytes[start..]
            .iter()
            .take_while(|b| b.is_ascii_hexdigit())
            .count()
    };
    (0..bytes.len()).any(|i| {
        let after_0x =
            bytes[i] == b'0' && bytes.get(i + 1).is_some_and(|b| *b == b'x' || *b == b'X');
        let after_hash = bytes[i] == b'#' && bytes.get(i + 1) != Some(&b'[');
        let start = if after_0x {
            i + 2
        } else if after_hash {
            i + 1
        } else {
            return false;
        };
        start <= bytes.len() && matches!(hex_run(start), 6 | 8)
    })
}

const COLOUR_CALLS: [&str; 10] = [
    "rgb(",
    "rgba(",
    "hsla(",
    "white()",
    "black()",
    "red()",
    "green()",
    "blue()",
    "transparent_black()",
    "opaque_grey(",
];

fn has_colour_call(code: &str) -> bool {
    let bytes = code.as_bytes();
    COLOUR_CALLS.iter().any(|needle| {
        code.match_indices(needle).any(|(idx, _)| {
            idx == 0 || {
                let prev = bytes[idx - 1];
                !(prev.is_ascii_alphanumeric() || prev == b'_')
            }
        })
    })
}

const SHADOW_CALLS: [&str; 5] = [
    ".shadow_sm(",
    ".shadow_md(",
    ".shadow_lg(",
    ".shadow_xl(",
    ".shadow_2xl(",
];

#[test]
fn style_guard() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(!files.is_empty(), "no source files under {}", src.display());

    let mut violations = Vec::new();
    for path in files {
        let is_token_module = path.file_name().is_some_and(|n| n == TOKEN_MODULE);
        let rel = path
            .strip_prefix(&src)
            .unwrap_or(&path)
            .display()
            .to_string();
        for (n, line) in production_source(&path).lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            let mut flag =
                |rule: &str| violations.push(format!("{rel}:{} {rule}: {}", n + 1, line.trim()));
            if code.contains("FontWeight::MEDIUM") {
                flag("FontWeight::MEDIUM is banned");
            }
            if code.contains(".dropdown_menu(") {
                flag(".dropdown_menu( is banned (shadow halos on Mica)");
            }
            if code.contains("Tooltip::new(") {
                flag("Tooltip::new( outside the flat-tooltip helper");
            }
            if SHADOW_CALLS.iter().any(|s| code.contains(s)) {
                flag("drop shadow helper is banned on native-glass surfaces; use .shadow_none()");
            }
            if is_token_module {
                continue;
            }
            if code.contains("text_size(") {
                flag("text_size( outside the token module; use TypeScale");
            }
            if code.contains(".font_family(\"") {
                flag("font-family literal outside the token module");
            }
            if has_hex_colour(code) || has_colour_call(code) {
                flag("colour literal outside the token module");
            }
        }
    }
    assert!(
        violations.is_empty(),
        "style guard violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn hex_detector_catches_literals_and_skips_attributes() {
    assert!(has_hex_colour("let c = 0xF3F3F3;"));
    assert!(has_hex_colour("\"#005FB8\""));
    assert!(!has_hex_colour("#[derive(Debug)]"));
    assert!(!has_hex_colour("let n = 0x10;"));
}

#[test]
fn colour_call_detector_respects_identifier_boundaries() {
    assert!(has_colour_call("div().bg(red())"));
    assert!(has_colour_call("gpui_kit::rgba(0x11223344)"));
    assert!(has_colour_call("rgb(0x112233)"));
    assert!(!has_colour_call("deferred(anchored().child(el))"));
    assert!(!has_colour_call("let hovered = centered();"));
}
