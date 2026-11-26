//! Just enough of the Windows shortcut format to find what a `.lnk` points at.
//!
//! Resolving a shortcut normally means `IShellLink`, which lives behind the
//! `windows` crate's COM feature; enabling that feature on top of the shell
//! and GDI ones aborts rustc with an out-of-memory on this machine. The format
//! is documented (MS-SHLLINK) and the part needed here is small, so it is read
//! directly instead.
//!
//! Only the target path is extracted. Arguments, working directory and the
//! rest are irrelevant: launching still goes through the shortcut itself, and
//! the target is wanted purely to pull an un-badged icon out of the real
//! executable.

/// Offset of `LinkFlags` in the fixed-size header.
const LINK_FLAGS_OFFSET: usize = 0x14;
/// The header is a fixed 0x4C bytes; everything else follows it.
const HEADER_SIZE: usize = 0x4C;

const HAS_LINK_TARGET_ID_LIST: u32 = 1 << 0;
const HAS_LINK_INFO: u32 = 1 << 1;

/// `LinkInfo` carries the Unicode path fields only when its header is at
/// least this large.
const LINK_INFO_HEADER_WITH_UNICODE: u32 = 0x24;

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    let slice = bytes.get(at..at + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    let slice = bytes.get(at..at + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Reads a NUL-terminated single-byte string.
fn ansi_at(bytes: &[u8], at: usize) -> Option<String> {
    let rest = bytes.get(at..)?;
    let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    Some(String::from_utf8_lossy(&rest[..end]).into_owned())
}

/// Reads a NUL-terminated UTF-16 string.
fn wide_at(bytes: &[u8], at: usize) -> Option<String> {
    let rest = bytes.get(at..)?;
    let units: Vec<u16> = rest
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != 0)
        .collect();

    (!units.is_empty()).then(|| String::from_utf16_lossy(&units))
}

/// The file a shortcut points at, if it records one.
///
/// Returns `None` for shortcuts with no local target: those pointing at a
/// packaged app, a virtual shell folder, or a network location that is
/// described only by its ID list.
pub fn target_of(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    parse(&bytes)
}

const HAS_NAME: u32 = 1 << 2;
const HAS_RELATIVE_PATH: u32 = 1 << 3;
const HAS_WORKING_DIR: u32 = 1 << 4;
const HAS_ARGUMENTS: u32 = 1 << 5;
const IS_UNICODE: u32 = 1 << 7;

/// What a shortcut launches: the file it points at and what it passes that file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub target: String,
    /// The command line arguments as written; empty when the shortcut records none. `None`
    /// when the file ends inside the strings that hold them: they are not known, which is
    /// not the same as there being none.
    pub arguments: Option<String>,
}

/// The target and the arguments of the shortcut at `path`, if it records a target.
pub fn link_at(path: &std::path::Path) -> Option<Link> {
    let bytes = std::fs::read(path).ok()?;
    link_of(&bytes)
}

/// [`parse`] and the arguments after it, on bytes.
///
/// Two shortcuts to one program with different arguments are two things to launch ("Developer
/// PowerShell" and "Developer Command Prompt" both run one `cmd.exe`), and the target alone
/// cannot tell them apart.
pub fn link_of(bytes: &[u8]) -> Option<Link> {
    let target = parse(bytes)?;
    Some(Link {
        target,
        arguments: arguments_of(bytes),
    })
}

/// The `COMMAND_LINE_ARGUMENTS` string of the StringData that follows `LinkInfo`: after the
/// name, the relative path and the working directory, whichever the flags say are there. Each
/// is a 16-bit count and then that many characters, UTF-16 when the shortcut says it is
/// Unicode and single-byte otherwise, with no terminator.
fn arguments_of(bytes: &[u8]) -> Option<String> {
    let flags = u32_at(bytes, LINK_FLAGS_OFFSET)?;
    let mut cursor = HEADER_SIZE;
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        let size = u16_at(bytes, cursor)? as usize;
        cursor = cursor.checked_add(2)?.checked_add(size)?;
    }
    // `parse` found a target, which only a shortcut with `LinkInfo` has.
    let info_size = u32_at(bytes, cursor)? as usize;
    cursor = cursor.checked_add(info_size)?;

    let width = if flags & IS_UNICODE != 0 { 2 } else { 1 };
    for skipped in [HAS_NAME, HAS_RELATIVE_PATH, HAS_WORKING_DIR] {
        if flags & skipped != 0 {
            let count = u16_at(bytes, cursor)? as usize;
            cursor = cursor.checked_add(2)?.checked_add(count.checked_mul(width)?)?;
        }
    }
    if flags & HAS_ARGUMENTS == 0 {
        return Some(String::new());
    }
    let count = u16_at(bytes, cursor)? as usize;
    cursor = cursor.checked_add(2)?;
    let text = bytes.get(cursor..cursor.checked_add(count.checked_mul(width)?)?)?;
    Some(if width == 2 {
        let units: Vec<u16> = text
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(text).into_owned()
    })
}

/// Split out from the file read so it can be tested on bytes directly.
pub fn parse(bytes: &[u8]) -> Option<String> {
    if bytes.len() < HEADER_SIZE || u32_at(bytes, 0)? != HEADER_SIZE as u32 {
        return None;
    }

    let flags = u32_at(bytes, LINK_FLAGS_OFFSET)?;
    let mut cursor = HEADER_SIZE;

    // The target ID list is a shell-internal structure. Its contents are not
    // needed, only its length, so it can be stepped over.
    if flags & HAS_LINK_TARGET_ID_LIST != 0 {
        let size = u16_at(bytes, cursor)? as usize;
        cursor = cursor.checked_add(2)?.checked_add(size)?;
    }

    if flags & HAS_LINK_INFO == 0 {
        return None;
    }

    let info = cursor;
    let info_header_size = u32_at(bytes, info + 0x04)?;

    // Unicode fields when present, since the ANSI ones lose anything outside
    // the system code page.
    if info_header_size >= LINK_INFO_HEADER_WITH_UNICODE {
        if let Some(offset) = u32_at(bytes, info + 0x1C) {
            if offset != 0 {
                if let Some(found) = wide_at(bytes, info + offset as usize) {
                    return Some(found);
                }
            }
        }
    }

    let offset = u32_at(bytes, info + 0x10)?;
    if offset == 0 {
        return None;
    }

    let found = ansi_at(bytes, info + offset as usize)?;
    (!found.is_empty()).then_some(found)
}

/// `EnvironmentVariableDataBlock`: its size and signature, then the target 260 bytes single-byte
/// and 520 bytes UTF-16.
const ENVIRONMENT_BLOCK_SIZE: u32 = 0x314;
const ENVIRONMENT_BLOCK_SIGNATURE: u32 = 0xA000_0001;

/// The target a shortcut writes with environment variables (`%windir%\system32\taskmgr.exe`),
/// unexpanded, from its `EnvironmentVariableDataBlock`. Windows' own Start menu shortcuts, Task
/// Manager's among them, record their target only there, with no `LinkInfo` for [`target_of`].
pub fn environment_target_of(path: &std::path::Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    environment_target(&bytes)
}

/// [`environment_target_of`] on bytes: the block is found by its size and signature among the
/// extra data blocks at the end of the file.
pub fn environment_target(bytes: &[u8]) -> Option<String> {
    let block = (HEADER_SIZE..bytes.len().saturating_sub(8)).find(|&at| {
        u32_at(bytes, at) == Some(ENVIRONMENT_BLOCK_SIZE)
            && u32_at(bytes, at + 4) == Some(ENVIRONMENT_BLOCK_SIGNATURE)
    })?;
    let inside = bytes.get(..block + ENVIRONMENT_BLOCK_SIZE as usize)?;
    let found = wide_at(inside, block + 8 + 260)
        .or_else(|| ansi_at(&inside[..block + 8 + 260], block + 8))?;
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A shortcut that names its target only in an `EnvironmentVariableDataBlock`, as Windows'
    /// own Start menu shortcuts do: the header, the block and the terminal block.
    pub(crate) fn environment_shortcut(target: &str) -> Vec<u8> {
        const HAS_EXP_STRING: u32 = 1 << 9;
        let mut bytes = vec![0u8; HEADER_SIZE];
        bytes[..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        bytes[LINK_FLAGS_OFFSET..LINK_FLAGS_OFFSET + 4]
            .copy_from_slice(&(HAS_EXP_STRING | IS_UNICODE).to_le_bytes());
        let mut block = vec![0u8; ENVIRONMENT_BLOCK_SIZE as usize];
        block[..4].copy_from_slice(&ENVIRONMENT_BLOCK_SIZE.to_le_bytes());
        block[4..8].copy_from_slice(&ENVIRONMENT_BLOCK_SIGNATURE.to_le_bytes());
        block[8..8 + target.len()].copy_from_slice(target.as_bytes());
        for (at, unit) in target.encode_utf16().enumerate() {
            block[8 + 260 + at * 2..8 + 260 + at * 2 + 2].copy_from_slice(&unit.to_le_bytes());
        }
        bytes.extend(block);
        bytes.extend([0u8; 4]);
        bytes
    }

    /// A shortcut with only an environment block has no `LinkInfo` target, and its environment
    /// target is read whole.
    #[test]
    fn a_shortcut_named_by_environment_variables_gives_that_target() {
        let bytes = environment_shortcut(r"%windir%\system32\taskmgr.exe");
        assert_eq!(parse(&bytes), None);
        assert_eq!(
            environment_target(&bytes).as_deref(),
            Some(r"%windir%\system32\taskmgr.exe")
        );
        assert_eq!(environment_target(&shortcut(r"C:\a.exe", [None; 4], true)), None);
    }

    /// A shortcut file written out field by field: the header, a `LinkInfo` holding `target`
    /// (both the single-byte and the Unicode copy), then the StringData the arguments sit in.
    pub(crate) fn shortcut(target: &str, strings: [Option<&str>; 4], unicode: bool) -> Vec<u8> {
        let [name, relative, working, arguments] = strings;
        let mut flags = HAS_LINK_INFO;
        for (set, flag) in [
            (name.is_some(), HAS_NAME),
            (relative.is_some(), HAS_RELATIVE_PATH),
            (working.is_some(), HAS_WORKING_DIR),
            (arguments.is_some(), HAS_ARGUMENTS),
            (unicode, IS_UNICODE),
        ] {
            if set {
                flags |= flag;
            }
        }
        let mut out = vec![0u8; HEADER_SIZE];
        out[..4].copy_from_slice(&(HEADER_SIZE as u32).to_le_bytes());
        out[LINK_FLAGS_OFFSET..LINK_FLAGS_OFFSET + 4].copy_from_slice(&flags.to_le_bytes());

        let ansi_at = 0x24u32;
        let wide: Vec<u8> = target
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        let wide_at = ansi_at + target.len() as u32 + 1;
        let size = wide_at + wide.len() as u32;
        let mut info = vec![0u8; 0x24];
        info[..4].copy_from_slice(&size.to_le_bytes());
        info[4..8].copy_from_slice(&0x24u32.to_le_bytes());
        info[8..12].copy_from_slice(&1u32.to_le_bytes());
        info[0x10..0x14].copy_from_slice(&ansi_at.to_le_bytes());
        info[0x1C..0x20].copy_from_slice(&wide_at.to_le_bytes());
        info.extend_from_slice(target.as_bytes());
        info.push(0);
        info.extend_from_slice(&wide);
        out.extend_from_slice(&info);

        for text in [name, relative, working, arguments].into_iter().flatten() {
            if unicode {
                let units: Vec<u16> = text.encode_utf16().collect();
                out.extend_from_slice(&(units.len() as u16).to_le_bytes());
                out.extend(units.into_iter().flat_map(u16::to_le_bytes));
            } else {
                out.extend_from_slice(&(text.len() as u16).to_le_bytes());
                out.extend_from_slice(text.as_bytes());
            }
        }
        out
    }

    const CMD: &str = r"C:\Windows\System32\cmd.exe";
    const ARGUMENTS: &str = r#"/k "C:\Program Files\Microsoft Visual Studio\vcvars64.bat""#;

    /// The arguments follow the name, the relative path and the working directory, whichever of
    /// them the flags say are there, and are read with the character width the shortcut says.
    #[test]
    fn the_arguments_come_after_the_strings_the_flags_name() {
        for unicode in [true, false] {
            let bytes = shortcut(
                CMD,
                [
                    Some("Developer Command Prompt"),
                    Some(r"..\..\System32\cmd.exe"),
                    Some(r"C:\Users\x"),
                    Some(ARGUMENTS),
                ],
                unicode,
            );
            assert_eq!(
                link_of(&bytes),
                Some(Link {
                    target: CMD.to_string(),
                    arguments: Some(ARGUMENTS.to_string())
                }),
                "unicode {unicode}"
            );
            assert_eq!(parse(&bytes).as_deref(), Some(CMD), "parse still reads the target");
        }
        // Only the arguments present: nothing in front of them to step over.
        let bare = shortcut(CMD, [None, None, None, Some("/c ver")], true);
        assert_eq!(link_of(&bare).and_then(|l| l.arguments).as_deref(), Some("/c ver"));
    }

    /// A shortcut that records no arguments passes none, which is known, and is not the same as
    /// not being able to read them.
    #[test]
    fn a_shortcut_with_no_arguments_has_empty_ones() {
        let bytes = shortcut(CMD, [Some("Command Prompt"), None, Some(r"C:\Users\x"), None], true);
        assert_eq!(
            link_of(&bytes),
            Some(Link {
                target: CMD.to_string(),
                arguments: Some(String::new())
            })
        );
    }

    /// A file that ends inside the strings keeps its target and does not know its arguments.
    #[test]
    fn a_truncated_shortcut_keeps_its_target_and_not_its_arguments() {
        let bytes = shortcut(CMD, [None, None, Some(r"C:\Users\x"), Some(ARGUMENTS)], true);
        for cut in [bytes.len() - 1, bytes.len() - 2 * ARGUMENTS.len(), bytes.len() - 2 * ARGUMENTS.len() - 11] {
            assert_eq!(
                link_of(&bytes[..cut]),
                Some(Link {
                    target: CMD.to_string(),
                    arguments: None
                }),
                "cut at {cut} of {}",
                bytes.len()
            );
        }
    }

    /// Without `LinkInfo` there is no target to launch, and so no link.
    #[test]
    fn a_shortcut_with_no_link_info_has_no_link() {
        let mut bytes = shortcut(CMD, [None, None, None, Some("/c ver")], true);
        bytes[LINK_FLAGS_OFFSET] &= !(HAS_LINK_INFO as u8);
        assert_eq!(link_of(&bytes), None);
        assert_eq!(parse(&bytes), None);
    }
}
