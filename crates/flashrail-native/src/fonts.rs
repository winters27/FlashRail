//! The interface fonts, embedded masked and handed to GPUI unpacked.
//!
//! GPUI's text system takes TrueType or OpenType bytes and refuses a WOFF2 outright
//! (`DWRITE_E_FILEFORMAT`), so each face is kept as its official WOFF2 and unpacked in
//! memory at start by DirectWrite's own decoder, which is what a browser does with the same file.
//!
//! Satoshi's licence allows embedding the font but not offering the file, and a WOFF2 kept as is
//! can be carved back out of an exe by its `wOF2` signature. Compressing does not prevent that: a
//! WOFF2 is already brotli inside, so brotli stores it verbatim (measured 2026-11-17: 42,588 bytes
//! in, 42,592 out, the file intact inside). So `build.rs` masks every byte with [`mask`] and this
//! module unmasks at start; `scripts/verify-exe.mjs` fails an exe that holds the raw bytes.

use std::borrow::Cow;

/// Satoshi's family name inside the file. Not "Satoshi": asking for that draws Segoe UI.
pub const SATOSHI_FAMILY: &str = "Satoshi Variable";
/// Inter's family name inside the `@fontsource-variable/inter` file.
pub const INTER_FAMILY: &str = "Inter Variable";

/// Satoshi's WOFF2, masked by `build.rs`; empty in a development build made without it.
const SATOSHI_MASKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/satoshi.woff2.masked"));
/// Inter's Latin WOFF2, masked by `build.rs`; empty in a development build made without it.
const INTER_MASKED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/inter.woff2.masked"));

/// The byte every font byte at `index` is XORed with, here and in `build.rs`'s copy of this
/// function. Not secrecy, only no recognisable file inside the exe: the high byte of a
/// multiplicative hash of the position, so no run of the mask repeats a pattern a carver could key on.
pub const fn mask(index: usize) -> u8 {
    ((index as u32).wrapping_mul(2_654_435_761) >> 24) as u8
}

/// Satoshi's WOFF2 bytes as published, or `None` in a development build made without the file.
pub fn satoshi_woff2() -> Option<Vec<u8>> {
    unmask(SATOSHI_MASKED)
}

/// Inter's WOFF2 bytes as published, or `None` in a development build made without the file.
pub fn inter_woff2() -> Option<Vec<u8>> {
    unmask(INTER_MASKED)
}

fn unmask(masked: &[u8]) -> Option<Vec<u8>> {
    if masked.is_empty() {
        return None;
    }
    Some(
        masked
            .iter()
            .enumerate()
            .map(|(i, b)| b ^ mask(i))
            .collect(),
    )
}

/// Decodes a WOFF2 into the font it wraps, in memory, with DirectWrite
/// (`IDWriteFactory5::UnpackFontFile`). Nothing is written anywhere.
pub fn unpack_woff2(bytes: &[u8]) -> windows::core::Result<Vec<u8>> {
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory5, IDWriteFontFileStream, DWRITE_CONTAINER_TYPE_WOFF2,
        DWRITE_FACTORY_TYPE_ISOLATED,
    };
    // SAFETY: the factory and the stream are owned COM objects released on drop; the fragment is
    // read whole, copied out, then released before the stream is.
    unsafe {
        let factory: IDWriteFactory5 = DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED)?;
        let stream: IDWriteFontFileStream = factory.UnpackFontFile(
            DWRITE_CONTAINER_TYPE_WOFF2,
            bytes.as_ptr() as *const _,
            bytes.len() as u32,
        )?;
        let size = stream.GetFileSize()?;
        let mut start: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut context: *mut core::ffi::c_void = std::ptr::null_mut();
        stream.ReadFileFragment(&mut start, 0, size, &mut context)?;
        let out = std::slice::from_raw_parts(start as *const u8, size as usize).to_vec();
        stream.ReleaseFileFragment(context);
        Ok(out)
    }
}

/// Unpacks both faces and adds them to GPUI's text system. Returns each family with `Ok` when it
/// was added, or the reason it was not.
pub fn register(cx: &mut gpui_kit::App) -> Vec<(&'static str, Result<(), String>)> {
    [
        (SATOSHI_FAMILY, satoshi_woff2()),
        (INTER_FAMILY, inter_woff2()),
    ]
    .into_iter()
    .map(|(family, bytes)| {
        let outcome = match bytes {
            None => Err("not in this build".to_string()),
            Some(bytes) => match unpack_woff2(&bytes) {
                Err(e) => Err(format!("DirectWrite could not unpack it: {e}")),
                Ok(font) => cx
                    .text_system()
                    .add_fonts(vec![Cow::Owned(font)])
                    .map_err(|e| format!("GPUI refused it: {e}")),
            },
        };
        (family, outcome)
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_come_back_as_the_published_woff2() {
        for (name, bytes) in [("Satoshi", satoshi_woff2()), ("Inter", inter_woff2())] {
            let Some(bytes) = bytes else {
                // A development build without the file; FLASHRAIL_FONT=required turns this into a
                // build failure instead (build.rs).
                eprintln!("{name}: not in this build, skipped");
                continue;
            };
            assert_eq!(&bytes[..4], b"wOF2", "{name} unmasks to a WOFF2");
        }
    }

    #[test]
    fn the_embedded_bytes_do_not_start_like_a_woff2() {
        if !SATOSHI_MASKED.is_empty() {
            assert_ne!(&SATOSHI_MASKED[..4], b"wOF2");
        }
    }

    #[test]
    fn unpacking_gives_an_sfnt() {
        let Some(bytes) = satoshi_woff2() else {
            eprintln!("Satoshi: not in this build, skipped");
            return;
        };
        let font = unpack_woff2(&bytes).expect("DirectWrite unpacks Satoshi");
        let tag = &font[..4];
        assert!(
            tag == [0, 1, 0, 0] || tag == b"OTTO" || tag == b"true",
            "an sfnt starts with a version tag, got {tag:?}"
        );
        assert!(
            font.len() > bytes.len(),
            "the unpacked font is larger than its WOFF2"
        );
    }

    #[test]
    fn a_woff2_is_not_a_font_until_unpacked() {
        assert!(unpack_woff2(b"not a font at all").is_err());
    }
}
