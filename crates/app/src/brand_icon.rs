//! Compile-time embedded brand icon assets and GPUI titlebar `RenderImage` decoder.

use std::sync::{Arc, OnceLock};

use gpui_kit::RenderImage;
use smallvec::SmallVec;

/// Win32 icon resource ID matching `app.rc` and `gpui-pre-windows` `LoadImageW`.
pub const APP_ICON_RESOURCE_ID: u16 = 1;

/// Multi-resolution Windows ICO embedded at compile time.
#[cfg_attr(not(test), allow(dead_code))]
pub const APP_ICO_BYTES: &[u8] = include_bytes!("../../../assets/icons/app-icon.ico");

/// 64x64 transparent RGBA PNG used by the custom titlebar, embedded at compile time.
pub const TITLEBAR_ICON_PNG_BYTES: &[u8] =
    include_bytes!("../../../assets/icons/app-icon-titlebar.png");

/// Validate an ICO container header and directory entries, returning `(width, height)` per frame.
#[cfg_attr(not(test), allow(dead_code))]
pub fn parse_ico_dimensions(ico_bytes: &[u8]) -> Result<Vec<(u32, u32)>, String> {
    if ico_bytes.len() < 6 {
        return Err("ICO buffer shorter than 6-byte ICONDIR header".to_owned());
    }
    let reserved = u16::from_le_bytes([ico_bytes[0], ico_bytes[1]]);
    let image_type = u16::from_le_bytes([ico_bytes[2], ico_bytes[3]]);
    let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) as usize;
    if reserved != 0 {
        return Err(format!("invalid ICO reserved field: {reserved}"));
    }
    if image_type != 1 {
        return Err(format!("invalid ICO type field: {image_type}"));
    }
    if count == 0 {
        return Err("ICO contains zero image entries".to_owned());
    }
    let dir_end = count
        .checked_mul(16)
        .and_then(|n| n.checked_add(6))
        .ok_or_else(|| "ICO directory size overflow".to_owned())?;
    if ico_bytes.len() < dir_end {
        return Err(format!(
            "ICO buffer ({}) shorter than directory ({dir_end})",
            ico_bytes.len()
        ));
    }

    let mut dims = Vec::with_capacity(count);
    for idx in 0..count {
        let off = 6 + idx * 16;
        let width = match ico_bytes[off] {
            0 => 256,
            v => u32::from(v),
        };
        let height = match ico_bytes[off + 1] {
            0 => 256,
            v => u32::from(v),
        };
        let bytes_in_res = u32::from_le_bytes([
            ico_bytes[off + 8],
            ico_bytes[off + 9],
            ico_bytes[off + 10],
            ico_bytes[off + 11],
        ]) as usize;
        let image_offset = u32::from_le_bytes([
            ico_bytes[off + 12],
            ico_bytes[off + 13],
            ico_bytes[off + 14],
            ico_bytes[off + 15],
        ]) as usize;
        if bytes_in_res == 0 {
            return Err(format!("ICO entry {idx} has zero payload length"));
        }
        let end = image_offset
            .checked_add(bytes_in_res)
            .ok_or_else(|| format!("ICO entry {idx} offset overflow"))?;
        if image_offset < dir_end || end > ico_bytes.len() {
            return Err(format!(
                "ICO entry {idx} payload range [{image_offset}, {end}) out of bounds ({})",
                ico_bytes.len()
            ));
        }
        dims.push((width, height));
    }
    Ok(dims)
}

/// Convert packed RGBA8 pixels to BGRA8 in place for GPUI `RenderImage`.
pub(crate) fn rgba_to_bgra_in_place(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// Decode an embedded PNG into a GPUI BGRA8 [`RenderImage`].
pub fn decode_png_to_bgra_render_image(png_bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let mut rgba = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png)
        .map_err(|e| format!("decode brand icon PNG failed: {e}"))?
        .to_rgba8();
    rgba_to_bgra_in_place(&mut rgba);
    let frames = SmallVec::from_elem(image::Frame::new(rgba), 1);
    Ok(Arc::new(RenderImage::new(frames)))
}

/// Return the cached titlebar brand icon [`RenderImage`], decoded once on first access.
pub fn titlebar_icon_image() -> Option<Arc<RenderImage>> {
    static CACHED: OnceLock<Option<Arc<RenderImage>>> = OnceLock::new();
    CACHED
        .get_or_init(|| decode_png_to_bgra_render_image(TITLEBAR_ICON_PNG_BYTES).ok())
        .clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXPECTED_SIZES: [(u32, u32); 7] = [
        (16, 16),
        (24, 24),
        (32, 32),
        (48, 48),
        (64, 64),
        (128, 128),
        (256, 256),
    ];

    fn parse_ico_payloads(ico_bytes: &[u8]) -> Vec<((u32, u32), &[u8])> {
        let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) as usize;
        (0..count)
            .map(|i| {
                let off = 6 + i * 16;
                let w = match ico_bytes[off] {
                    0 => 256,
                    v => u32::from(v),
                };
                let h = match ico_bytes[off + 1] {
                    0 => 256,
                    v => u32::from(v),
                };
                let size = u32::from_le_bytes([
                    ico_bytes[off + 8],
                    ico_bytes[off + 9],
                    ico_bytes[off + 10],
                    ico_bytes[off + 11],
                ]) as usize;
                let img_off = u32::from_le_bytes([
                    ico_bytes[off + 12],
                    ico_bytes[off + 13],
                    ico_bytes[off + 14],
                    ico_bytes[off + 15],
                ]) as usize;
                ((w, h), &ico_bytes[img_off..img_off + size])
            })
            .collect()
    }

    #[test]
    fn embedded_ico_contains_all_seven_rgba_frames_with_transparent_corners() {
        let dims = parse_ico_dimensions(APP_ICO_BYTES).expect("embedded ICO must parse");
        assert_eq!(dims, EXPECTED_SIZES);

        for ((w, h), payload) in parse_ico_payloads(APP_ICO_BYTES) {
            let img = image::load_from_memory_with_format(payload, image::ImageFormat::Png)
                .expect("ICO frame must be valid PNG")
                .to_rgba8();
            assert_eq!(img.dimensions(), (w, h));
            for (cx, cy) in [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
                assert_eq!(
                    img.get_pixel(cx, cy).0[3],
                    0,
                    "corner ({cx}, {cy}) in {w}x{h} ICO frame must be transparent"
                );
            }
        }
    }

    #[test]
    fn parse_ico_dimensions_rejects_invalid_headers() {
        assert!(parse_ico_dimensions(&[]).is_err());
        assert!(parse_ico_dimensions(&[1, 0, 1, 0, 0, 0]).is_err());
        assert!(parse_ico_dimensions(&[0, 0, 2, 0, 0, 0]).is_err());
        assert!(parse_ico_dimensions(&[0, 0, 1, 0, 1, 0]).is_err());
        let truncated_entry = [
            0, 0, 1, 0, 1, 0, // header: 1 entry
            16, 16, 0, 0, 1, 0, 32, 0, // entry start
            100, 0, 0, 0, // size = 100
            22, 0, 0, 0, // offset = 22 (past EOF)
        ];
        assert!(parse_ico_dimensions(&truncated_entry).is_err());
    }

    #[test]
    fn titlebar_png_is_64x64_transparent_rgba_and_swizzles_to_bgra() {
        let img =
            image::load_from_memory_with_format(TITLEBAR_ICON_PNG_BYTES, image::ImageFormat::Png)
                .expect("titlebar PNG must decode")
                .to_rgba8();
        assert_eq!(img.dimensions(), (64, 64));
        for (cx, cy) in [(0, 0), (63, 0), (0, 63), (63, 63)] {
            assert_eq!(img.get_pixel(cx, cy).0[3], 0);
        }
        assert!(
            img.get_pixel(32, 32).0[3] > 0,
            "center pixel must be opaque"
        );

        let mut pixel = [10u8, 20, 30, 200];
        rgba_to_bgra_in_place(&mut pixel);
        assert_eq!(pixel, [30, 20, 10, 200]);

        let decoded = decode_png_to_bgra_render_image(TITLEBAR_ICON_PNG_BYTES)
            .expect("titlebar PNG must decode to RenderImage");
        let cached = titlebar_icon_image().expect("titlebar_icon_image must return Some");
        assert!(Arc::ptr_eq(&cached, &titlebar_icon_image().unwrap()));
        assert_eq!(decoded.size(0), cached.size(0));
    }
}
