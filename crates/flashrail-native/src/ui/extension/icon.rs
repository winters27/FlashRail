//! Native GPUI renderer for Raycast `ExtIcon` (469 Phosphor marks, text marks,
//! custom signal/progress shapes, emoji glyphs, local assets, and data-URI images).

use std::sync::{Arc, OnceLock};

use flashrail_core::exthost::view::{
    parse_literal_rgba, ExtColor, ExtIcon, ExtIconKind, IconMask,
};
use flashrail_core::launcher::marks::Marks;
use gpui_kit::{
    div, hsla, img, prelude::*, px, rgb, AnyElement, FontWeight, Hsla, Image, ImageFormat,
    ObjectFit, SharedString,
};

use crate::ui::icons::Icons;
use crate::ui::launcher::RowColours;

fn marks() -> &'static Marks {
    static MARKS: OnceLock<Marks> = OnceLock::new();
    MARKS.get_or_init(Marks::default)
}

pub fn ext_color_hsla(color: &ExtColor, colours: &RowColours) -> Hsla {
    match color {
        ExtColor::Blue => {
            if colours.light {
                rgb(0x1E40AF).into()
            } else {
                rgb(0x60A5FA).into()
            }
        }
        ExtColor::Green => {
            if colours.light {
                rgb(0x166534).into()
            } else {
                rgb(0x4ADE80).into()
            }
        }
        ExtColor::Red => {
            if colours.light {
                rgb(0x991B1B).into()
            } else {
                colours.danger_text
            }
        }
        ExtColor::Yellow => {
            if colours.light {
                rgb(0x854D0E).into()
            } else {
                rgb(0xFACC15).into()
            }
        }
        ExtColor::Orange => {
            if colours.light {
                rgb(0x9A3412).into()
            } else {
                rgb(0xFB923C).into()
            }
        }
        ExtColor::Magenta => {
            if colours.light {
                rgb(0x9D174D).into()
            } else {
                rgb(0xF472B6).into()
            }
        }
        ExtColor::Purple => {
            if colours.light {
                rgb(0x6B21A8).into()
            } else {
                rgb(0xC084FC).into()
            }
        }
        ExtColor::PrimaryText => colours.text,
        ExtColor::SecondaryText => colours.meta,
        ExtColor::Literal(raw) => {
            if let Some((r, g, b, a)) = parse_literal_rgba(raw) {
                let c: Hsla = rgb(((r as u32) << 16) | ((g as u32) << 8) | (b as u32)).into();
                c.opacity(f32::from(a) / 255.0)
            } else {
                colours.meta
            }
        }
    }
}

pub fn tag_pill_palette(tint: Option<&ExtColor>, colours: &RowColours) -> (Hsla, Hsla, Hsla) {
    let Some(color) = tint else {
        let bg = if colours.light {
            hsla(0.0, 0.0, 0.96, 0.78)
        } else {
            hsla(0.0, 0.0, 1.0, 0.065)
        };
        return (bg, colours.hairline, colours.meta);
    };
    let ink = ext_color_hsla(color, colours);
    if colours.light {
        let bg = hsla(ink.h, (ink.s * 0.45).min(0.65), 0.93, 0.88);
        let border = ink.opacity(0.32);
        (bg, border, ink)
    } else {
        let bg = ink.opacity(0.16);
        let border = ink.opacity(0.28);
        (bg, border, ink)
    }
}

pub fn render_phosphor_mark(
    mark: &str,
    size_px: f32,
    ink: Hsla,
    light: bool,
    icons: &mut Icons,
) -> Option<AnyElement> {
    let resolved = flashrail_core::exthost::icons::resolve_mark(mark).unwrap_or(mark);
    let svg_path = marks().outline_by_mark(resolved)?;
    let px_u32 = size_px.round().max(10.0) as u32;
    let picture = icons.line(svg_path, px_u32, hsla_to_rgba(ink), !light);
    Some(
        div()
            .size(px(size_px))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .child(img(picture).size(px(size_px)).object_fit(ObjectFit::Contain))
            .into_any_element(),
    )
}

fn hsla_to_rgba(color: Hsla) -> (u8, u8, u8, f32) {
    let rgba = color.to_rgb();
    (
        (rgba.r * 255.0).round() as u8,
        (rgba.g * 255.0).round() as u8,
        (rgba.b * 255.0).round() as u8,
        rgba.a,
    )
}

const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
const MAX_RASTER_DIM: u32 = 4096;
const MAX_RASTER_PIXELS: u64 = 4_194_304;

pub fn is_safe_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let lower = text.trim_start_matches('\u{feff}').to_ascii_lowercase();
    for forbidden in [
        "<!doctype",
        "<!entity",
        "<image",
        ":image",
        "<feimage",
        ":feimage",
        "&#",
    ] {
        if lower.contains(forbidden) {
            return false;
        }
    }
    let bytes_lc = lower.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes_lc.len() {
        if &bytes_lc[i..i + 4] == b"href" {
            let prev_ok = i == 0 || !bytes_lc[i - 1].is_ascii_alphanumeric();
            if prev_ok {
                let mut j = i + 4;
                while j < bytes_lc.len() && bytes_lc[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes_lc.len() && bytes_lc[j] == b'=' {
                    j += 1;
                    while j < bytes_lc.len() && bytes_lc[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes_lc.len() && (bytes_lc[j] == b'"' || bytes_lc[j] == b'\'') {
                        j += 1;
                    }
                    while j < bytes_lc.len() && bytes_lc[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if bytes_lc.get(j) != Some(&b'#') {
                        return false;
                    }
                }
            }
        }
        i += 1;
    }
    true
}

pub(crate) fn validate_raster_bytes_with_dims(
    bytes: Vec<u8>,
    fmt: image::ImageFormat,
) -> Option<(Vec<u8>, ImageFormat, (u32, u32))> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    let (w, h) = image::ImageReader::with_format(std::io::Cursor::new(&bytes), fmt)
        .into_dimensions()
        .ok()?;
    if w == 0
        || h == 0
        || w > MAX_RASTER_DIM
        || h > MAX_RASTER_DIM
        || u64::from(w) * u64::from(h) > MAX_RASTER_PIXELS
    {
        return None;
    }
    if matches!(fmt, image::ImageFormat::Gif | image::ImageFormat::WebP) {
        let decoded = image::load_from_memory_with_format(&bytes, fmt).ok()?;
        let mut png = std::io::Cursor::new(Vec::new());
        decoded.write_to(&mut png, image::ImageFormat::Png).ok()?;
        let out = png.into_inner();
        if out.is_empty() || out.len() > MAX_IMAGE_BYTES {
            return None;
        }
        return Some((out, ImageFormat::Png, (w, h)));
    }
    let gpui_fmt = match fmt {
        image::ImageFormat::Png => ImageFormat::Png,
        image::ImageFormat::Jpeg => ImageFormat::Jpeg,
        image::ImageFormat::Bmp => ImageFormat::Bmp,
        image::ImageFormat::Ico => ImageFormat::Ico,
        _ => return None,
    };
    Some((bytes, gpui_fmt, (w, h)))
}

fn validate_raster_bytes(bytes: Vec<u8>, fmt: image::ImageFormat) -> Option<(Vec<u8>, ImageFormat)> {
    let (safe, gpui_fmt, _) = validate_raster_bytes_with_dims(bytes, fmt)?;
    Some((safe, gpui_fmt))
}

pub fn decode_asset_image(bytes: Vec<u8>, ext: &str) -> Option<Arc<Image>> {
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return None;
    }
    if ext == "svg" {
        if !is_safe_svg(&bytes) {
            return None;
        }
        return Some(Arc::new(Image::from_bytes(ImageFormat::Svg, bytes)));
    }
    let img_fmt = match ext {
        "png" => image::ImageFormat::Png,
        "jpg" | "jpeg" => image::ImageFormat::Jpeg,
        "gif" => image::ImageFormat::Gif,
        "webp" => image::ImageFormat::WebP,
        "ico" => image::ImageFormat::Ico,
        "bmp" => image::ImageFormat::Bmp,
        _ => return None,
    };
    let (safe_bytes, gpui_fmt) = validate_raster_bytes(bytes, img_fmt)?;
    Some(Arc::new(Image::from_bytes(gpui_fmt, safe_bytes)))
}

pub fn decode_data_uri_image(uri: &str) -> Option<Arc<Image>> {
    if uri.len() > MAX_IMAGE_BYTES * 2 {
        return None;
    }
    let rest = uri.strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    let lower = meta.to_ascii_lowercase();
    let ext = if lower.starts_with("image/png") {
        "png"
    } else if lower.starts_with("image/jpeg") || lower.starts_with("image/jpg") {
        "jpg"
    } else if lower.starts_with("image/webp") {
        "webp"
    } else if lower.starts_with("image/gif") {
        "gif"
    } else if lower.starts_with("image/svg+xml") {
        "svg"
    } else {
        return None;
    };
    let bytes = if lower.contains(";base64") {
        decode_base64(payload)?
    } else {
        percent_decode(payload).into_bytes()
    };
    decode_asset_image(bytes, ext)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn text_mark_label(mark: &str) -> Option<String> {
    if let Some(num) = mark.strip_prefix("numeral-").or_else(|| mark.strip_prefix("number-")) {
        return Some(num.to_string());
    }
    if mark == "letters-lower" {
        return Some("aa".to_string());
    }
    if mark == "letters-upper" {
        return Some("AA".to_string());
    }
    if let Some(ch) = mark.strip_prefix("lower-") {
        return Some(ch.to_ascii_lowercase());
    }
    if let Some(ch) = mark.strip_prefix("upper-") {
        return Some(ch.to_ascii_uppercase());
    }
    None
}

fn render_custom_shape(mark: &str, size_px: f32, ink: Hsla, colours: &RowColours) -> Option<AnyElement> {
    if let Some(level_str) = mark.strip_prefix("bars-") {
        let level: usize = level_str.parse().ok()?;
        let muted = ink.opacity(0.24);
        let bar_w = (size_px * 0.14).clamp(2.5, 9.0);
        let bar_gap = (size_px * 0.08).clamp(2.0, 5.5);
        let bar_r = (bar_w * 0.35).clamp(1.0, 3.0);
        let pad_y = (size_px * 0.14).clamp(2.0, 9.0);
        let mut bars = div()
            .size(px(size_px))
            .flex_none()
            .flex()
            .items_end()
            .justify_center()
            .gap(px(bar_gap))
            .pb(px(pad_y));
        for idx in 1..=4 {
            let h = (size_px - pad_y * 2.0) * (idx as f32 / 4.0);
            bars = bars.child(
                div()
                    .w(px(bar_w))
                    .h(px(h.max(3.0)))
                    .rounded(px(bar_r))
                    .bg(if idx <= level { ink } else { muted }),
            );
        }
        return Some(bars.into_any_element());
    }
    if let Some(pct_str) = mark.strip_prefix("progress-") {
        let pct: f32 = pct_str.parse().ok()?;
        let frac = (pct / 100.0).clamp(0.0, 1.0);
        let track_h = (size_px * 0.22).clamp(6.0, 12.0);
        let fill_h = (track_h - 2.0).max(4.0);
        let fill_w = ((size_px - 4.0) * frac).round();
        return Some(
            div()
                .size(px(size_px))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(size_px - 2.0))
                        .h(px(track_h))
                        .rounded(px(track_h * 0.5))
                        .bg(if colours.light {
                            hsla(0.0, 0.0, 0.0, 0.12)
                        } else {
                            hsla(0.0, 0.0, 1.0, 0.14)
                        })
                        .p(px(1.0))
                        .child(
                            div()
                                .h(px(fill_h))
                                .w(px(fill_w))
                                .rounded(px(fill_h * 0.5))
                                .bg(ink),
                        ),
                )
                .into_any_element(),
        );
    }
    if let Some(bangs_str) = mark
        .strip_prefix("shout-")
        .or_else(|| mark.strip_prefix("exclamation-"))
    {
        let count: usize = bangs_str.parse().ok()?;
        let label = "!".repeat(count.clamp(1, 3));
        return Some(
            div()
                .size(px(size_px))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((size_px * 0.65).max(10.0)))
                .font_weight(FontWeight::BOLD)
                .text_color(ink)
                .child(label)
                .into_any_element(),
        );
    }
    None
}

pub enum ResolvedIconAsset {
    Loaded(Arc<Image>),
    Pending,
    None,
}

pub fn render_pending_tile(size_px: f32, radius: gpui_kit::Pixels, colours: &RowColours) -> AnyElement {
    div()
        .size(px(size_px))
        .flex_none()
        .rounded(radius)
        .bg(if colours.light {
            hsla(0.0, 0.0, 0.0, 0.05)
        } else {
            hsla(0.0, 0.0, 1.0, 0.06)
        })
        .border_1()
        .border_color(colours.hairline)
        .into_any_element()
}

pub fn render_ext_icon_resolved(
    icon: &ExtIcon,
    size_px: f32,
    fallback_title: &str,
    asset: ResolvedIconAsset,
    icons: &mut Icons,
    colours: &RowColours,
) -> AnyElement {
    let radius = match icon.mask {
        IconMask::Circle => px(size_px / 2.0),
        IconMask::RoundedRectangle => px((size_px * 0.25).clamp(4.0, 8.0)),
        IconMask::None => px(4.0),
    };
    match (&icon.kind, asset) {
        (ExtIconKind::Asset(_) | ExtIconKind::Image(_), ResolvedIconAsset::Pending) => {
            render_pending_tile(size_px, radius, colours)
        }
        (ExtIconKind::Asset(_) | ExtIconKind::Image(_), ResolvedIconAsset::Loaded(pic)) => {
            render_ext_icon(icon, size_px, fallback_title, Some(pic), icons, colours)
        }
        (ExtIconKind::Asset(_) | ExtIconKind::Image(_), ResolvedIconAsset::None) => {
            if let Some(fb) = icon.fallback.as_deref() {
                if !matches!(fb.kind, ExtIconKind::Image(_) | ExtIconKind::Asset(_)) {
                    return render_ext_icon(fb, size_px, fallback_title, None, icons, colours);
                }
            }
            render_monogram_tile(fallback_title, size_px, radius, colours)
        }
        (_, ResolvedIconAsset::Loaded(pic)) => {
            render_ext_icon(icon, size_px, fallback_title, Some(pic), icons, colours)
        }
        _ => render_ext_icon(icon, size_px, fallback_title, None, icons, colours),
    }
}

pub fn render_ext_icon(
    icon: &ExtIcon,
    size_px: f32,
    fallback_title: &str,
    asset_image: Option<Arc<Image>>,
    icons: &mut Icons,
    colours: &RowColours,
) -> AnyElement {
    let ink = icon
        .tint
        .as_ref()
        .map(|c| ext_color_hsla(c, colours))
        .unwrap_or(colours.meta);
    let radius = match icon.mask {
        IconMask::Circle => px(size_px / 2.0),
        IconMask::RoundedRectangle => px((size_px * 0.25).clamp(4.0, 8.0)),
        IconMask::None => px(4.0),
    };

    match &icon.kind {
        ExtIconKind::Glyph(text) => div()
            .size(px(size_px))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px((size_px * 0.78).max(12.0)))
            .text_color(ink)
            .child(text.clone())
            .into_any_element(),

        ExtIconKind::Asset(_) | ExtIconKind::Image(_) => {
            if let Some(picture) = asset_image {
                div()
                    .size(px(size_px))
                    .flex_none()
                    .rounded(radius)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(picture)
                            .size(px(size_px))
                            .object_fit(ObjectFit::Cover),
                    )
                    .into_any_element()
            } else {
                render_monogram_tile(fallback_title, size_px, radius, colours)
            }
        }

        ExtIconKind::Mark(name) => {
            let resolved = flashrail_core::exthost::icons::resolve_mark(name).unwrap_or(name);
            if let Some(svg_path) = marks().outline_by_mark(resolved) {
                let px_u32 = size_px.round().max(12.0) as u32;
                let picture = icons.line(svg_path, px_u32, hsla_to_rgba(ink), !colours.light);
                return div()
                    .size(px(size_px))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(img(picture).size(px(size_px)).object_fit(ObjectFit::Contain))
                    .into_any_element();
            }
            if let Some(custom) = render_custom_shape(resolved, size_px, ink, colours) {
                return custom;
            }
            if let Some(label) = text_mark_label(resolved) {
                return div()
                    .size(px(size_px))
                    .flex_none()
                    .rounded(px(4.5))
                    .border_1()
                    .border_color(ink.opacity(0.45))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((size_px * 0.48).max(9.0)))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ink)
                    .child(label)
                    .into_any_element();
            }
            render_monogram_tile(
                if fallback_title.is_empty() {
                    name
                } else {
                    fallback_title
                },
                size_px,
                radius,
                colours,
            )
        }
    }
}

pub fn render_monogram_tile(
    title: &str,
    size_px: f32,
    radius: gpui_kit::Pixels,
    colours: &RowColours,
) -> AnyElement {
    let ch = title
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('E')
        .to_ascii_uppercase();
    let bg = if colours.light {
        hsla(0.0, 0.0, 0.0, 0.05)
    } else {
        hsla(0.0, 0.0, 1.0, 0.065)
    };
    div()
        .size(px(size_px))
        .flex_none()
        .rounded(radius)
        .bg(bg)
        .border_1()
        .border_color(colours.hairline)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size_px * 0.48).max(9.5)))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(colours.meta)
        .child(SharedString::from(ch.to_string()))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn svg_safety_filter_rejects_external_image_unc_and_entity_smuggling() {
        for bad in [
            "<svg xmlns='http://www.w3.org/2000/svg'><image href='\\\\attacker\\share\\a.png'/></svg>",
            "<svg xmlns='http://www.w3.org/2000/svg'><svg:image xlink:href='C:\\secret.png'/></svg>",
            "<svg xmlns='http://www.w3.org/2000/svg'><filter><feImage href='file:///etc/passwd'/></filter></svg>",
            "<!DOCTYPE svg [<!ENTITY x SYSTEM 'file:///C:/win.ini'>]><svg>&x;</svg>",
            "<svg><a href='https://evil.example'><rect/></a></svg>",
            "<svg><&#x69;mage href='\\\\127.0.0.1\\x'/></svg>",
        ] {
            assert!(!is_safe_svg(bad.as_bytes()), "must reject: {bad}");
            assert!(decode_asset_image(bad.as_bytes().to_vec(), "svg").is_none());
        }
        for good in [
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 16 16'><path d='M0 0h16v16H0z'/></svg>",
            "<svg xmlns='http://www.w3.org/2000/svg'><defs><path id='p' d='M1 1h2'/></defs><use href='#p'/></svg>",
        ] {
            assert!(is_safe_svg(good.as_bytes()), "must accept: {good}");
            assert!(decode_asset_image(good.as_bytes().to_vec(), "svg").is_some());
        }
    }
}
