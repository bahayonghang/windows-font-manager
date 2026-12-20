//! Style guard: keeps tokens, typography and Mica-safe overlays in one place.
//!
//! Walks `src/**/*.rs`, strips `#[cfg(test)]`-annotated items while keeping
//! surrounding production code and line numbers intact, and fails on:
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

/// Skip a Rust raw string (`r#"..."#`) starting at `bytes[idx] == b'r'`.
/// Returns the index just past the closing quote + hashes if matched.
fn skip_raw_string(bytes: &[u8], idx: usize) -> Option<usize> {
    let mut i = idx + 1;
    let mut hashes = 0usize;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut k = 0usize;
            while k < hashes && i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' {
                k += 1;
            }
            if k == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

/// Skip a normal string (`"..."`) starting at `bytes[idx] == b'"'`.
fn skip_string(bytes: &[u8], idx: usize) -> usize {
    let mut i = idx + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

/// Skip a char literal (`'a'`, `'\''`, etc.) if `bytes[idx] == b'\''` looks like one.
fn skip_char_literal(bytes: &[u8], idx: usize) -> Option<usize> {
    let mut i = idx + 1;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'\\' {
        i += 1;
        if i >= bytes.len() {
            return None;
        }
        // Handle simple escapes, `\xNN`, `\u{...}`.
        if bytes[i] == b'x' {
            i = (i + 3).min(bytes.len());
        } else if bytes[i] == b'u' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'}' {
                i += 1;
            }
            i = (i + 1).min(bytes.len());
        } else {
            i += 1;
        }
    } else if bytes[i] != b'\'' && bytes[i] != b'\n' {
        // Advance one UTF-8 scalar value.
        let lead = bytes[i];
        let step = if lead < 0x80 {
            1
        } else if lead < 0xE0 {
            2
        } else if lead < 0xF0 {
            3
        } else {
            4
        };
        i = (i + step).min(bytes.len());
    } else {
        return None;
    }
    (i < bytes.len() && bytes[i] == b'\'').then_some(i + 1)
}

/// Skip a line comment (`//...`) or nested block comment (`/*...*/`).
fn skip_comment(bytes: &[u8], idx: usize) -> Option<usize> {
    if bytes[idx] != b'/' || idx + 1 >= bytes.len() {
        return None;
    }
    if bytes[idx + 1] == b'/' {
        let mut i = idx + 2;
        while i < bytes.len() && bytes[i] != b'\n' {
            i += 1;
        }
        return Some(i);
    }
    if bytes[idx + 1] == b'*' {
        let mut i = idx + 2;
        let mut depth = 1usize;
        while i + 1 < bytes.len() && depth > 0 {
            if bytes[i] == b'/' && bytes[i + 1] == b'*' {
                depth += 1;
                i += 2;
            } else if bytes[i] == b'*' && bytes[i + 1] == b'/' {
                depth -= 1;
                i += 2;
            } else {
                i += 1;
            }
        }
        return Some(i);
    }
    None
}

/// Find the end byte offset of the item immediately following a `#[cfg(test)]` attribute.
/// Handles both brace-delimited items (`mod tests { ... }`, `fn helper() { ... }`)
/// and semicolon-terminated declarations (`mod preview_tests;`, `use foo;`).
fn find_cfg_test_item_end(bytes: &[u8], start: usize) -> usize {
    let mut i = start;
    let mut brace_depth = 0usize;
    let mut seen_open_brace = false;
    while i < bytes.len() {
        if let Some(next) = skip_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b'r'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            && let Some(next) = skip_raw_string(bytes, i)
        {
            i = next;
            continue;
        }
        if bytes[i] == b'"' {
            i = skip_string(bytes, i);
            continue;
        }
        if bytes[i] == b'\''
            && let Some(next) = skip_char_literal(bytes, i)
        {
            i = next;
            continue;
        }
        match bytes[i] {
            b'{' => {
                seen_open_brace = true;
                brace_depth += 1;
            }
            b'}' if seen_open_brace => {
                brace_depth = brace_depth.saturating_sub(1);
                if brace_depth == 0 {
                    return i + 1;
                }
            }
            b';' if !seen_open_brace => {
                return i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// Strip only `#[cfg(test)]`-annotated items while preserving newlines so line numbers match.
fn strip_cfg_test_items(source: &str) -> String {
    let mut out = source.as_bytes().to_vec();
    let bytes = source.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if let Some(next) = skip_comment(bytes, i) {
            i = next;
            continue;
        }
        if bytes[i] == b'r'
            && (i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_'))
            && let Some(next) = skip_raw_string(bytes, i)
        {
            i = next;
            continue;
        }
        if bytes[i] == b'"' {
            i = skip_string(bytes, i);
            continue;
        }
        if bytes[i] == b'\''
            && let Some(next) = skip_char_literal(bytes, i)
        {
            i = next;
            continue;
        }
        if bytes[i] == b'#' && bytes[i..].starts_with(b"#[cfg(test)]") {
            let item_end = find_cfg_test_item_end(bytes, i + b"#[cfg(test)]".len());
            for b in &mut out[i..item_end] {
                if *b != b'\n' && *b != b'\r' {
                    *b = b' ';
                }
            }
            i = item_end;
            continue;
        }
        i += 1;
    }
    String::from_utf8(out).expect("ASCII space blanking preserves UTF-8")
}

/// Production code only: strips `#[cfg(test)]`-annotated items without truncating the file.
fn production_source(path: &Path) -> String {
    let text = fs::read_to_string(path).expect("read source");
    strip_cfg_test_items(&text)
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

#[test]
fn strip_cfg_test_items_preserves_trailing_production_code_and_line_numbers() {
    let sample = "\
pub fn before() {}
#[cfg(test)]
pub fn helper() {
    let s = \"}\"; // }
    let w = FontWeight::MEDIUM;
    let _ = (s, w);
}
#[cfg(test)]
mod preview_tests;
pub fn after_prod() {
    let bad = FontWeight::MEDIUM;
    let _ = bad;
}
";
    let stripped = strip_cfg_test_items(sample);
    assert_eq!(stripped.lines().count(), sample.lines().count());
    assert!(stripped.contains("pub fn before() {}"));
    assert!(stripped.contains("pub fn after_prod()"));
    assert!(!stripped.contains("pub fn helper()"));
    assert!(!stripped.contains("mod preview_tests;"));
    assert_eq!(
        stripped.matches("FontWeight::MEDIUM").count(),
        1,
        "only production occurrence must remain"
    );
}

#[test]
fn production_source_keeps_theme_rs_code_after_inline_cfg_test_helper() {
    let theme_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/theme.rs");
    let stripped = production_source(&theme_path);
    assert!(
        stripped.contains("pub struct Tokens"),
        "Tokens after Tint::over (#[cfg(test)]) must be scanned"
    );
    assert!(
        stripped.contains("pub trait TypeScale"),
        "TypeScale after Tint::over (#[cfg(test)]) must be scanned"
    );
    assert!(
        !stripped.contains("fn contrast_across_all_six_presets_and_all_six_groups"),
        "mod tests must still be stripped"
    );
}
