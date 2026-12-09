//! Embedded SIL Open Font License 1.1 font binaries used by the annotation
//! text renderer and UI typography.

pub const GEIST_REGULAR: &[u8] = include_bytes!("assets/fonts/Geist-Regular.ttf");
pub const GEIST_MEDIUM: &[u8] = include_bytes!("assets/fonts/Geist-Medium.ttf");
pub const GEIST_SEMIBOLD: &[u8] = include_bytes!("assets/fonts/Geist-SemiBold.ttf");
pub const GEIST_BOLD: &[u8] = include_bytes!("assets/fonts/Geist-Bold.ttf");
pub const NOTO_SANS_REGULAR: &[u8] = include_bytes!("assets/fonts/NotoSans-Regular.ttf");
pub const NOTO_SANS_SEMIBOLD_SUBSET: &[u8] =
    include_bytes!("assets/fonts/NotoSans-SemiBold-subset.ttf");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_fonts_are_valid_sfnt_tables() {
        for (name, bytes) in [
            ("Geist-Regular", GEIST_REGULAR),
            ("Geist-Medium", GEIST_MEDIUM),
            ("Geist-SemiBold", GEIST_SEMIBOLD),
            ("Geist-Bold", GEIST_BOLD),
            ("NotoSans-Regular", NOTO_SANS_REGULAR),
            ("NotoSans-SemiBold-subset", NOTO_SANS_SEMIBOLD_SUBSET),
        ] {
            assert!(bytes.len() > 1024, "{name} should not be empty");
            let parsed = skrifa::FontRef::from_index(bytes, 0);
            assert!(
                parsed.is_ok(),
                "{name} failed skrifa parse: {:?}",
                parsed.err()
            );
        }
    }
}
