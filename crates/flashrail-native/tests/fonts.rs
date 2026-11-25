//! Satoshi loads from the bytes embedded in Flashrail into GPUI's real DirectWrite text system
//! and resolves at exactly `wght` 400, 500 and 600 (hunk H4), and the launcher's symbols and CJK
//! text draw through font fallback, never as `.notdef`.
//!
//! "From the embedded bytes, at an exact weight" is checked by metrics, not by a font name: each
//! weight's advances must equal those of a face this test builds itself from the same bytes at
//! exactly that `wght`. A per-user installed Satoshi cannot satisfy the 600 case (its named
//! instances stop at 500 and 700), and the control proves it: a text system without Flashrail's
//! bytes resolves 600 to something else.

use gpui_kit::{Font, FontFeatures, FontRun, FontStyle, FontWeight, PlatformTextSystem, px};
use flashrail_native::fonts::{SATOSHI_FAMILY, satoshi_woff2, unpack_woff2};
use windows::Win32::Graphics::DirectWrite::*;
use windows::core::Interface;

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
    text_system.layout_line(SAMPLE, px(40.), &runs).width.as_f32()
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
    assert_eq!(glyphs.len(), text.chars().count(), "one glyph per character: {glyphs:?}");
    assert!(glyphs.iter().all(|id| *id != 0), ".notdef drawn: {glyphs:?}");
}
