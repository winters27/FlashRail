//! Satoshi loads from the bytes embedded in Flashrail into GPUI's real DirectWrite text system
//! and resolves at exactly `wght` 400, 500 and 600 (hunk H4), and the launcher's symbols and CJK
//! text draw through font fallback, never as `.notdef`.
//!
//! "From the embedded bytes, at an exact weight" is checked by metrics, not by a font name: each
//! weight's advances must equal those of a face this test builds itself from the same bytes at
//! exactly that `wght`. A per-user installed Satoshi cannot satisfy the 600 case (its named
//! instances stop at 500 and 700), and the control proves it: a text system without Flashrail's
//! bytes resolves 600 to something else.

use flashrail_native::fonts::{satoshi_woff2, unpack_woff2, SATOSHI_FAMILY};
use gpui_kit::{px, Font, FontFeatures, FontRun, FontStyle, FontWeight, PlatformTextSystem};
use windows::core::Interface;
use windows::Win32::Graphics::DirectWrite::*;

const SAMPLE: &str = "Hamburgefonstiv WWW mmm";

/// The rule `build.rs` stops a build by, its own file so it can be held here.
#[path = "../build/retired.rs"]
mod retired;

/// A build with a variable from before the rename set is refused, naming the one to set: the
/// fonts' and the built index's, each on its own; with only the new names set, or none, it goes
/// on (L1PASSB M11: the refusal had no case).
#[test]
fn a_build_with_a_retired_variable_set_is_refused_naming_the_new_one() {
    let set = |names: &'static [&'static str]| move |name: &str| names.contains(&name);
    assert_eq!(
        retired::refused(set(&["SILL_FONT"])).as_deref(),
        Some("SILL_FONT is no longer read: set FLASHRAIL_FONT instead")
    );
    assert_eq!(
        retired::refused(set(&["SILL_BUILT_INDEX"])).as_deref(),
        Some("SILL_BUILT_INDEX is no longer read: set FLASHRAIL_BUILT_INDEX instead")
    );
    assert_eq!(
        retired::refused(set(&["FLASHRAIL_FONT", "FLASHRAIL_BUILT_INDEX"])),
        None
    );
    assert_eq!(retired::refused(set(&[])), None);
}

fn satoshi(weight: f32) -> Font {
    Font {
        family: SATOSHI_FAMILY.into(),
        features: FontFeatures::default(),
        fallbacks: None,
        weight: FontWeight(weight),
        style: FontStyle::Normal,
    }
}

/// The design advances of `SAMPLE`'s characters in a face made from `ttf` at exactly `wght`.
fn reference_advances(ttf: &[u8], wght: f32) -> Vec<i32> {
    unsafe {
        let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
        let loader = factory.CreateInMemoryFontFileLoader().unwrap();
        factory.RegisterFontFileLoader(&loader).unwrap();
        let file = loader
            .CreateInMemoryFontFileReference(&factory, ttf.as_ptr().cast(), ttf.len() as u32, None)
            .unwrap();
        let factory6: IDWriteFactory6 = factory.cast().unwrap();
        let face = factory6
            .CreateFontResource(&file, 0)
            .unwrap()
            .CreateFontFace(
                DWRITE_FONT_SIMULATIONS_NONE,
                &[DWRITE_FONT_AXIS_VALUE {
                    axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                    value: wght,
                }],
            )
            .unwrap();
        let advances = SAMPLE
            .chars()
            .map(|ch| {
                let codepoint = ch as u32;
                let mut glyph = 0u16;
                face.GetGlyphIndices(&codepoint, 1, &mut glyph).unwrap();
                let mut metrics = DWRITE_GLYPH_METRICS::default();
                face.GetDesignGlyphMetrics(&glyph, 1, &mut metrics, false)
                    .unwrap();
                metrics.advanceWidth as i32
            })
            .collect();
        factory.UnregisterFontFileLoader(&loader).unwrap();
        advances
    }
}

/// Text drawn without subpixel rendering (every window that is not opaque) is rastered with
/// many coverage levels (hunk H15): the glyphs of a secondary word in Satoshi at 13 px take
/// more than three times the 17 a grayscale analysis's `ALIASED_1x1` texture can hold, through
/// GPUI's own text system.
#[test]
fn text_without_subpixel_rendering_is_rastered_with_many_coverage_levels() {
    let Some(woff2) = satoshi_woff2() else {
        if std::env::var("FLASHRAIL_FONT").as_deref() == Ok("required") {
            panic!("FLASHRAIL_FONT=required and this build has no Satoshi woff2 embedded");
        }
        eprintln!("skip: no Satoshi woff2 in this build (npm run fonts); FLASHRAIL_FONT=required fails here");
        return;
    };
    let ttf = unpack_woff2(&woff2).expect("the embedded woff2 unpacks");
    let platform = gpui_kit::platform::current_platform(false);
    let text_system = platform.text_system();
    text_system
        .add_fonts(vec![std::borrow::Cow::Owned(ttf)])
        .expect("the unpacked bytes load");
    let font_id = text_system.font_id(&satoshi(400.0)).unwrap();
    let mut levels = std::collections::BTreeSet::new();
    for ch in "WebSearchesApplication".chars() {
        let params = gpui_kit::RenderGlyphParams {
            font_id,
            glyph_id: text_system.glyph_for_char(font_id, ch).unwrap(),
            font_size: px(13.),
            subpixel_variant: gpui_kit::point(0, 0),
            scale_factor: 1.0,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: 0,
        };
        let bounds = text_system.glyph_raster_bounds(&params).unwrap();
        let (size, bytes) = text_system.rasterize_glyph(&params, bounds).unwrap();
        assert_eq!(
            bytes.len(),
            (size.width.0 * size.height.0) as usize,
            "{ch}: one byte a pixel in the atlas"
        );
        levels.extend(bytes);
    }
    assert!(
        levels.len() > 3 * 17,
        "{} coverage levels in the glyphs of a secondary word (a grayscale analysis holds 17)",
        levels.len()
    );
}

/// A line of Satoshi sits in its box where a browser sets it (hunk H16): GPUI's baseline, from
/// the ascent and descent its DirectWrite layout gives, equals the one centring the face's own
/// ascent plus descent in the box, at a row title's size and line and at Spectral's row meta.
/// A row title's descenders then end inside its 20 px box, which clips them. DirectWrite counts
/// Satoshi's 0.1 em line gap into the ascent, which set every line half a gap low.
#[test]
fn satoshi_lines_sit_where_a_browser_sets_them_and_keep_their_descenders() {
    use flashrail_native::ui::launcher::{
        SPECTRAL_META_LINE, SPECTRAL_META_SIZE, TITLE_LINE, TITLE_SIZE,
    };
    let Some(woff2) = satoshi_woff2() else {
        if std::env::var("FLASHRAIL_FONT").as_deref() == Ok("required") {
            panic!("FLASHRAIL_FONT=required and this build has no Satoshi woff2 embedded");
        }
        eprintln!("skip: no Satoshi woff2 in this build (npm run fonts); FLASHRAIL_FONT=required fails here");
        return;
    };
    let ttf = unpack_woff2(&woff2).expect("the embedded woff2 unpacks");
    let platform = gpui_kit::platform::current_platform(false);
    let text_system = platform.text_system();
    text_system
        .add_fonts(vec![std::borrow::Cow::Owned(ttf)])
        .expect("the unpacked bytes load");
    const TEXT: &str = "Everything you copied";
    for (what, weight, size, line) in [
        ("a row title", 400.0, TITLE_SIZE, TITLE_LINE),
        (
            "Spectral's row meta",
            400.0,
            SPECTRAL_META_SIZE,
            SPECTRAL_META_LINE,
        ),
    ] {
        let font_id = text_system.font_id(&satoshi(weight)).unwrap();
        let metrics = text_system.font_metrics(font_id);
        let per_unit = size / metrics.units_per_em as f32;
        assert!(
            metrics.line_gap > 0.0,
            "Satoshi carries a line gap, the case this guards"
        );
        let layout = text_system.layout_line(
            TEXT,
            px(size),
            &[FontRun {
                len: TEXT.len(),
                font_id,
            }],
        );
        let (ascent, descent) = (layout.ascent.as_f32(), layout.descent.as_f32());
        // GPUI's baseline in a box `line` tall (text_system/line.rs, `paint_line`).
        let baseline = (line - ascent - descent) / 2.0 + ascent;
        let (face_ascent, face_descent) = (metrics.ascent * per_unit, -metrics.descent * per_unit);
        let browser = (line - face_ascent - face_descent) / 2.0 + face_ascent;
        assert!(
            (baseline - browser).abs() < 0.05,
            "{what}: baseline {baseline:.2} px into its {line} px box, a browser's {browser:.2}"
        );
        if what == "a row title" {
            let lowest = "gjpqy"
                .chars()
                .map(|ch| {
                    let glyph = text_system.glyph_for_char(font_id, ch).unwrap();
                    let bounds = text_system.typographic_bounds(font_id, glyph).unwrap();
                    -bounds.origin.y * per_unit
                })
                .fold(0.0_f32, f32::max);
            assert!(
                lowest > 0.2 * size,
                "the descenders reach {lowest:.2} px below the baseline (design units read upside down?)"
            );
            assert!(
                baseline + lowest <= line,
                "{what}: its descenders end {:.2} px into a {line} px box",
                baseline + lowest
            );
        }
    }
}

/// What one way of rastering a run of glyphs comes to: the coverage values its pixels take,
/// its ink per glyph (coverage summed, 255 a whole pixel), and the share of its inked pixels
/// that are only partly covered.
#[derive(Debug, Default)]
struct Raster {
    levels: std::collections::BTreeSet<u8>,
    ink: f64,
    partial: usize,
    inked: usize,
    glyphs: usize,
}

impl Raster {
    fn add(&mut self, coverage: impl Iterator<Item = u8>) {
        self.glyphs += 1;
        for value in coverage {
            self.levels.insert(value);
            self.ink += f64::from(value) / 255.0;
            if value > 0 {
                self.inked += 1;
                if value < 255 {
                    self.partial += 1;
                }
            }
        }
    }

    fn line(&self) -> String {
        format!(
            "{:>3} values, ink {:>6.2} a glyph, {:>4.1} % partial",
            self.levels.len(),
            self.ink / self.glyphs.max(1) as f64,
            100.0 * self.partial as f64 / self.inked.max(1) as f64
        )
    }
}

/// E0b (SECTION-CE 1.4): the coverage the glyph rasters GPUI can make hold, measured on
/// DirectWrite directly with the embedded Satoshi. (a) is what GPUI draws without subpixel text
/// (a grayscale analysis read as `ALIASED_1x1`); (b) a ClearType analysis read as
/// `CLEARTYPE_3x1` and collapsed to one value a pixel by the mean of its three, as Skia's
/// `rgb_to_a8` does, which hunk H15 draws. A measurement, not a check: its numbers are in PROOF.
#[test]
#[ignore = "a measurement: run with --ignored --nocapture"]
fn grayscale_coverage_levels_against_cleartype_collapsed() {
    let Some(woff2) = satoshi_woff2() else {
        eprintln!("skip: no Satoshi woff2 in this build");
        return;
    };
    let ttf = unpack_woff2(&woff2).expect("the embedded woff2 unpacks");
    const WORDS: &str = "Google Search Web Searches Application Command";
    unsafe {
        let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).unwrap();
        let params = factory.CreateRenderingParams().unwrap();
        let params1: IDWriteRenderingParams1 = params.cast().unwrap();
        println!(
            "system: gamma {}, enhanced contrast {}, grayscale enhanced contrast {}, ClearType level {}, pixel geometry {:?}",
            params.GetGamma(),
            params.GetEnhancedContrast(),
            params1.GetGrayscaleEnhancedContrast(),
            params.GetClearTypeLevel(),
            params.GetPixelGeometry()
        );
        let loader = factory.CreateInMemoryFontFileLoader().unwrap();
        factory.RegisterFontFileLoader(&loader).unwrap();
        let file = loader
            .CreateInMemoryFontFileReference(&factory, ttf.as_ptr().cast(), ttf.len() as u32, None)
            .unwrap();
        let factory6: IDWriteFactory6 = factory.cast().unwrap();
        let resource = factory6.CreateFontResource(&file, 0).unwrap();
        for wght in [500.0f32, 400.0] {
            let face = resource
                .CreateFontFace(
                    DWRITE_FONT_SIMULATIONS_NONE,
                    &[DWRITE_FONT_AXIS_VALUE {
                        axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT,
                        value: wght,
                    }],
                )
                .unwrap();
            let glyphs: Vec<u16> = WORDS
                .chars()
                .filter(|ch| !ch.is_whitespace())
                .map(|ch| {
                    let codepoint = ch as u32;
                    let mut glyph = 0u16;
                    face.GetGlyphIndices(&codepoint, 1, &mut glyph).unwrap();
                    glyph
                })
                .collect();
            let plain: IDWriteFontFace = face.cast().unwrap();
            for size in [12.0f32, 13.0, 15.0, 18.0] {
                for scale in [1.0f32, 1.25, 1.5] {
                    let em = size * scale;
                    let mut mode = DWRITE_RENDERING_MODE1::default();
                    let mut fit = DWRITE_GRID_FIT_MODE::default();
                    face.GetRecommendedRenderingMode(
                        em,
                        96.0,
                        96.0,
                        None,
                        false,
                        DWRITE_OUTLINE_THRESHOLD_ANTIALIASED,
                        DWRITE_MEASURING_MODE_NATURAL,
                        None,
                        &mut mode,
                        &mut fit,
                    )
                    .unwrap();
                    if mode == DWRITE_RENDERING_MODE1_OUTLINE {
                        mode = DWRITE_RENDERING_MODE1_NATURAL_SYMMETRIC;
                    }
                    let (mut gray, mut collapsed) = (Raster::default(), Raster::default());
                    for variant in 0..4 {
                        for glyph in &glyphs {
                            let ids = [*glyph];
                            let advance = [0.0f32];
                            let offset = [DWRITE_GLYPH_OFFSET::default()];
                            let run = DWRITE_GLYPH_RUN {
                                fontFace: std::mem::ManuallyDrop::new(Some(plain.clone())),
                                fontEmSize: em,
                                glyphCount: 1,
                                glyphIndices: ids.as_ptr(),
                                glyphAdvances: advance.as_ptr(),
                                glyphOffsets: offset.as_ptr(),
                                isSideways: false.into(),
                                bidiLevel: 0,
                            };
                            let x = variant as f32 / 4.0;
                            for (antialias, texture, into) in [
                                (
                                    DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE,
                                    DWRITE_TEXTURE_ALIASED_1x1,
                                    &mut gray,
                                ),
                                (
                                    DWRITE_TEXT_ANTIALIAS_MODE_CLEARTYPE,
                                    DWRITE_TEXTURE_CLEARTYPE_3x1,
                                    &mut collapsed,
                                ),
                            ] {
                                let analysis = factory
                                    .CreateGlyphRunAnalysis(
                                        &run,
                                        None,
                                        mode,
                                        DWRITE_MEASURING_MODE_NATURAL,
                                        fit,
                                        antialias,
                                        x,
                                        0.0,
                                    )
                                    .unwrap();
                                let rect = analysis.GetAlphaTextureBounds(texture).unwrap();
                                let (w, h) = (
                                    (rect.right - rect.left).max(0) as usize,
                                    (rect.bottom - rect.top).max(0) as usize,
                                );
                                let per = if texture == DWRITE_TEXTURE_CLEARTYPE_3x1 {
                                    3
                                } else {
                                    1
                                };
                                let mut bytes = vec![0u8; w * h * per];
                                if !bytes.is_empty() {
                                    analysis
                                        .CreateAlphaTexture(texture, &rect, &mut bytes)
                                        .unwrap();
                                }
                                if per == 3 {
                                    into.add(bytes.chunks(3).map(|rgb| {
                                        ((u16::from(rgb[0])
                                            + u16::from(rgb[1])
                                            + u16::from(rgb[2])
                                            + 1)
                                            / 3) as u8
                                    }));
                                } else {
                                    into.add(bytes.into_iter());
                                }
                            }
                            std::mem::ManuallyDrop::into_inner(run.fontFace);
                        }
                    }
                    let ratio = collapsed.levels.len() as f64 / gray.levels.len().max(1) as f64;
                    let ink = (collapsed.ink - gray.ink) / gray.ink.max(1e-9);
                    println!(
                        "wght {wght} {size} px at {scale}: mode {} fit {}\n  (a) grayscale  {}\n  (b) collapsed  {}\n  (b)/(a) values {ratio:.1}x, ink {:+.1} %",
                        mode.0,
                        fit.0,
                        gray.line(),
                        collapsed.line(),
                        100.0 * ink
                    );
                }
            }
        }
        factory.UnregisterFontFileLoader(&loader).unwrap();
    }
}

/// The same advances as GPUI's text system resolves them for `font`.
fn resolved_advances(text_system: &dyn PlatformTextSystem, font: &Font) -> Vec<i32> {
    let font_id = text_system.font_id(font).unwrap();
    SAMPLE
        .chars()
        .map(|ch| {
            let glyph = text_system.glyph_for_char(font_id, ch).unwrap();
            text_system.advance(font_id, glyph).unwrap().width as i32
        })
        .collect()
}

fn layout_width(text_system: &dyn PlatformTextSystem, font: &Font) -> f32 {
    let font_id = text_system.font_id(font).unwrap();
    let runs = [FontRun {
        len: SAMPLE.len(),
        font_id,
    }];
    text_system
        .layout_line(SAMPLE, px(40.), &runs)
        .width
        .as_f32()
}

#[test]
fn satoshi_loads_from_the_embedded_bytes_at_exact_weights() {
    let Some(woff2) = satoshi_woff2() else {
        if std::env::var("FLASHRAIL_FONT").as_deref() == Ok("required") {
            panic!("FLASHRAIL_FONT=required and this build has no Satoshi woff2 embedded");
        }
        eprintln!("skip: no Satoshi woff2 in this build (npm run fonts); FLASHRAIL_FONT=required fails here");
        return;
    };
    let installed = std::env::var_os("LOCALAPPDATA")
        .map(|dir| {
            std::path::Path::new(&dir)
                .join(r"Microsoft\Windows\Fonts\Satoshi-Variable.ttf")
                .exists()
        })
        .unwrap_or(false);
    eprintln!("per-user Satoshi installed: {installed}");

    let ttf = unpack_woff2(&woff2).expect("UnpackFontFile accepts the embedded woff2");

    // Control: a text system without Flashrail's bytes cannot produce the exact 600.
    let control = gpui_kit::platform::current_platform(false);
    let control = control.text_system();
    let exact_600 = reference_advances(&ttf, 600.0);
    let control_600 = control
        .font_id(&satoshi(600.0))
        .ok()
        .map(|_| resolved_advances(control.as_ref(), &satoshi(600.0)));
    assert_ne!(
        control_600,
        Some(exact_600),
        "without Flashrail's bytes 600 must resolve elsewhere, or this test proves nothing"
    );

    let platform = gpui_kit::platform::current_platform(false);
    let text_system = platform.text_system();

    // Control: GPUI rejects the woff2 as shipped (DWRITE_E_FILEFORMAT); only the unpacked
    // bytes load.
    let raw = text_system
        .add_fonts(vec![std::borrow::Cow::Owned(woff2.clone())])
        .expect_err("the raw woff2 must be refused");
    let code = raw
        .downcast_ref::<windows::core::Error>()
        .map(|error| error.code().0 as u32);
    assert_eq!(code, Some(0x8898_5000), "{raw:#}");

    text_system
        .add_fonts(vec![std::borrow::Cow::Owned(ttf.clone())])
        .expect("the unpacked bytes load");

    for weight in [400.0, 500.0, 600.0] {
        assert_eq!(
            resolved_advances(text_system.as_ref(), &satoshi(weight)),
            reference_advances(&ttf, weight),
            "Satoshi at {weight} is the embedded face at exactly wght {weight}"
        );
    }
    assert_ne!(
        reference_advances(&ttf, 600.0),
        reference_advances(&ttf, 700.0),
        "the sample tells 600 from 700"
    );

    // The layout picks the same faces: each weight lays out wider than the one below it
    // (without H4, 600 laid out exactly as wide as 700).
    let widths: Vec<f32> = [400.0, 500.0, 600.0, 700.0]
        .into_iter()
        .map(|weight| layout_width(text_system.as_ref(), &satoshi(weight)))
        .collect();
    assert!(
        widths.windows(2).all(|pair| pair[0] < pair[1]),
        "widths at 400, 500, 600, 700: {widths:?}"
    );

    // Symbols and CJK the launcher draws come through fallback, never as glyph 0.
    let text = "\u{21B5} \u{232B} \u{0416} \u{6F22}";
    let font_id = text_system.font_id(&satoshi(400.0)).unwrap();
    let runs = [FontRun {
        len: text.len(),
        font_id,
    }];
    let layout = text_system.layout_line(text, px(16.), &runs);
    let glyphs: Vec<u32> = layout
        .runs
        .iter()
        .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id.0))
        .collect();
    assert_eq!(
        glyphs.len(),
        text.chars().count(),
        "one glyph per character: {glyphs:?}"
    );
    assert!(
        glyphs.iter().all(|id| *id != 0),
        ".notdef drawn: {glyphs:?}"
    );
}
