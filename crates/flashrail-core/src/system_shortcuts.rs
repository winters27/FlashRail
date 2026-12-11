//! Windows Print Screen & Snipping Tool status and competing screenshot tool detection.
//!
//! Ported from Snapflare (`system_shortcuts.rs` and `rivals.rs`):
//! - Reads `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled` (defaulting to
//!   enabled on Windows 11 22H2+ build 22621+ when absent, disabled on older builds).
//! - Reads Windows' `AllSystemSettings_*.xml` index files + `SHLoadIndirectString` to discover
//!   both the exact Settings page (`Bluetooth & devices > Keyboard` vs `Accessibility > Keyboard`)
//!   and the localized switch name shown on this machine.
//! - Scans running processes for competing screenshot tools that also claim Print Screen.

/// Where the Print Screen switch lived before newer Windows 11 builds moved it.
pub const PRINT_SCREEN_PAGE_OLD: &str = "ms-settings:easeofaccess-keyboard";
/// `Bluetooth & devices > Keyboard`, where newer Windows 11 builds keep it.
pub const PRINT_SCREEN_PAGE_NEW: &str = "ms-settings:devices-keyboard";
/// Fallback English switch label when `SHLoadIndirectString` is unavailable.
pub const DEFAULT_SWITCH_NAME: &str = "Use the Print screen key to open screen capture";
/// Fallback Windows Settings breadcrumb path.
pub const DEFAULT_PAGE_PATH: &str = "Bluetooth & devices > Keyboard";

/// Static facts read once from Windows' system settings index files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SystemShortcutFacts {
    pub page_uri: &'static str,
    pub page_path: &'static str,
    pub switch_name: String,
}

impl Default for SystemShortcutFacts {
    fn default() -> Self {
        Self {
            page_uri: PRINT_SCREEN_PAGE_NEW,
            page_path: DEFAULT_PAGE_PATH,
            switch_name: DEFAULT_SWITCH_NAME.to_string(),
        }
    }
}

/// Live Print Screen environment status for Settings > Screenshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrintScreenStatus {
    /// True when Windows itself hands plain Print Screen to Snipping Tool.
    pub windows_takes_print_screen: bool,
    /// Another running screenshot tool known to claim Print Screen, if any.
    pub rival: Option<String>,
    /// Exact localized switch label from this Windows installation.
    pub switch_name: String,
    /// Human-readable breadcrumb path in Windows Settings.
    pub page_path: String,
    /// `ms-settings:` URI opening the exact page carrying the Print Screen switch.
    pub page_uri: String,
}

impl Default for PrintScreenStatus {
    fn default() -> Self {
        let facts = SystemShortcutFacts::default();
        Self {
            windows_takes_print_screen: false,
            rival: None,
            switch_name: facts.switch_name,
            page_path: facts.page_path.to_string(),
            page_uri: facts.page_uri.to_string(),
        }
    }
}

/// A screenshot tool known to claim Print Screen while running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rival {
    pub name: &'static str,
    exes: &'static [&'static str],
}

/// Known tools that register or hook Print Screen, ordered most common first.
pub const KNOWN_RIVALS: &[Rival] = &[
    Rival {
        name: "Snapflare",
        exes: &["snapflare.exe"],
    },
    Rival {
        name: "Lightshot",
        exes: &["lightshot.exe"],
    },
    Rival {
        name: "ShareX",
        exes: &["sharex.exe"],
    },
    Rival {
        name: "Greenshot",
        exes: &["greenshot.exe"],
    },
    Rival {
        name: "Snagit",
        exes: &["snagit32.exe", "snagitcapture.exe"],
    },
    Rival {
        name: "PicPick",
        exes: &["picpick.exe"],
    },
    Rival {
        name: "FastStone Capture",
        exes: &["fscapture.exe"],
    },
    Rival {
        name: "Screenpresso",
        exes: &["screenpresso.exe"],
    },
    Rival {
        name: "Flameshot",
        exes: &["flameshot.exe"],
    },
];

/// Returns matching known rivals among `running` process names/paths, in [`KNOWN_RIVALS`] order.
pub fn rivals_among<'a>(running: impl IntoIterator<Item = &'a str>) -> Vec<&'static Rival> {
    let names: Vec<String> = running
        .into_iter()
        .map(|path| {
            path.rsplit(['\\', '/'])
                .next()
                .unwrap_or(path)
                .to_ascii_lowercase()
        })
        .collect();
    KNOWN_RIVALS
        .iter()
        .filter(|r| r.exes.iter().any(|exe| names.iter().any(|n| n == exe)))
        .collect()
}

/// Queries live Windows Print Screen ownership and running screenshot rivals.
///
/// Static OS settings index facts (`AllSystemSettings_*.xml`, ~5 MB) are cached
/// once per [`crate::core::Core`] inside `core.system_shortcut_facts`, while the
/// registry switch and running rival processes are probed live on every call.
pub fn probe_print_screen_status(core: &crate::core::Core) -> PrintScreenStatus {
    let facts = core.system_shortcut_facts.get_or_init(read_facts);
    PrintScreenStatus {
        windows_takes_print_screen: windows_print_screen_opens_snipping(),
        rival: detect_running_rivals(),
        switch_name: facts.switch_name.clone(),
        page_path: facts.page_path.to_string(),
        page_uri: facts.page_uri.to_string(),
    }
}

/// Opens the Windows Settings page holding the Print Screen switch through `crate::reach`.
pub fn open_print_screen_settings(core: &crate::core::Core, uri: &str) -> Result<(), String> {
    let target = match uri.trim() {
        PRINT_SCREEN_PAGE_OLD => PRINT_SCREEN_PAGE_OLD,
        PRINT_SCREEN_PAGE_NEW => PRINT_SCREEN_PAGE_NEW,
        _ => core.system_shortcut_facts.get_or_init(read_facts).page_uri,
    };
    crate::reach::open(core, target, None)
}

/// Whether an accelerator string represents plain unmodified Print Screen.
pub fn is_plain_print_screen(accelerator: &str) -> bool {
    let trimmed = accelerator.trim();
    trimmed.eq_ignore_ascii_case("PrintScreen")
        || trimmed.eq_ignore_ascii_case("PrtSc")
        || trimmed.eq_ignore_ascii_case("Print Screen")
}

fn read_facts() -> SystemShortcutFacts {
    #[cfg(windows)]
    {
        let files = index_files();
        let page_uri = print_screen_page_from(files.iter().map(String::as_str));
        let page_path = if page_uri == PRINT_SCREEN_PAGE_OLD {
            "Accessibility > Keyboard"
        } else {
            "Bluetooth & devices > Keyboard"
        };
        let switch_name =
            switch_name(&files).unwrap_or_else(|| DEFAULT_SWITCH_NAME.to_string());
        SystemShortcutFacts {
            page_uri,
            page_path,
            switch_name,
        }
    }
    #[cfg(not(windows))]
    {
        SystemShortcutFacts::default()
    }
}

/// Bounds `index_xml` from the `UsePrintScreenKeyForSnippingEnabled` entry up to its
/// closing `</SearchableContent>` tag so later unrelated settings can never be matched.
fn snipping_entry_slice(index_xml: &str) -> Option<&str> {
    let at = index_xml.find("UsePrintScreenKeyForSnippingEnabled")?;
    let rest = &index_xml[at..];
    let end = rest.find("</SearchableContent>").unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Extracts the Settings page (`<PageID>` or Windows 11 26300 `<Node Type="Page">`)
/// for `UsePrintScreenKeyForSnippingEnabled` from one XML index entry.
pub(crate) fn print_screen_page_in(index_xml: &str) -> Option<&'static str> {
    let entry = snipping_entry_slice(index_xml)?;
    for marker in ["<PageID>", "<Node Type=\"Page\">"] {
        if let Some(pos) = entry.find(marker) {
            let page = &entry[pos + marker.len()..];
            if page.starts_with("SettingsPageDevicesKeyboard") {
                return Some(PRINT_SCREEN_PAGE_NEW);
            }
            if page.starts_with("SettingsPageEaseOfAccessKeyboard") {
                return Some(PRINT_SCREEN_PAGE_OLD);
            }
        }
    }
    None
}

/// Picks the best Print Screen Settings URI across all `AllSystemSettings_*.xml` index files.
pub(crate) fn print_screen_page_from<'a>(
    index_files: impl IntoIterator<Item = &'a str>,
) -> &'static str {
    let found: Vec<&'static str> = index_files
        .into_iter()
        .filter_map(print_screen_page_in)
        .collect();
    if found.contains(&PRINT_SCREEN_PAGE_NEW) || found.is_empty() {
        PRINT_SCREEN_PAGE_NEW
    } else {
        PRINT_SCREEN_PAGE_OLD
    }
}

/// Extracts the indirect resource string (`@{windows?ms-resource://...}`) for the switch title.
pub(crate) fn switch_name_resource(index_xml: &str) -> Option<&str> {
    let entry = snipping_entry_slice(index_xml)?;
    let start = entry.find("<Description>")? + "<Description>".len();
    let end = start + entry[start..].find("</Description>")?;
    let value = entry[start..end].trim();
    (value.starts_with("@{") && value.contains("UsePrintScreenKeyForSnippingEnabled"))
        .then_some(value)
}

#[cfg(windows)]
fn index_files() -> Vec<String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let dir = std::path::Path::new(&root)
        .join("ImmersiveControlPanel")
        .join("Settings");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("AllSystemSettings_")
        })
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .collect()
}

#[cfg(windows)]
fn switch_name(index_files: &[String]) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::UI::Shell::SHLoadIndirectString;

    for xml in index_files {
        let Some(res) = switch_name_resource(xml) else {
            continue;
        };
        let mut buf = [0u16; 512];
        // SAFETY: `HSTRING` is NUL-terminated UTF-16 and `buf` is a writable UTF-16 slice.
        if unsafe { SHLoadIndirectString(&HSTRING::from(res), &mut buf, None) }.is_ok() {
            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let name = String::from_utf16_lossy(&buf[..len]);
            if !name.trim().is_empty() {
                return Some(name);
            }
        }
    }
    None
}

#[cfg(windows)]
fn windows_build_number() -> u32 {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

    let mut buf = [0u16; 32];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: stack buffer length matches `size` in bytes.
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
            .trim()
            .parse::<u32>()
            .unwrap_or(0)
    } else {
        0
    }
}

/// Reads `HKCU\Control Panel\Keyboard\PrintScreenKeyForSnippingEnabled`.
/// When missing, Windows 11 22H2+ (build 22621+) treats it as enabled.
#[cfg(windows)]
fn windows_print_screen_opens_snipping() -> bool {
    use windows::core::w;
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    let mut value: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    // SAFETY: `value` is a writable `u32` matching `size`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Control Panel\\Keyboard"),
            w!("PrintScreenKeyForSnippingEnabled"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut value as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        value != 0
    } else {
        windows_build_number() >= 22621
    }
}

#[cfg(not(windows))]
fn windows_print_screen_opens_snipping() -> bool {
    false
}

/// Formats one or more competing screenshot tool names in plain English.
pub(crate) fn format_rivals(rivals: &[&Rival]) -> Option<String> {
    match rivals {
        [] => None,
        [one] => Some(one.name.to_string()),
        [a, b] => Some(format!("{} and {}", a.name, b.name)),
        many => {
            let head: Vec<&str> = many[..many.len() - 1].iter().map(|r| r.name).collect();
            Some(format!("{}, and {}", head.join(", "), many[many.len() - 1].name))
        }
    }
}

#[cfg(windows)]
fn detect_running_rivals() -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    // SAFETY: standard Win32 process snapshot closed before returning.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let mut running = Vec::new();
    // SAFETY: `entry.dwSize` is initialized and `snap` is valid.
    if unsafe { Process32FirstW(snap, &mut entry) }.is_ok() {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            running.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
            // SAFETY: iterating valid snapshot handle.
            if unsafe { Process32NextW(snap, &mut entry) }.is_err() {
                break;
            }
        }
    }
    // SAFETY: `snap` is owned and closed once.
    unsafe {
        let _ = CloseHandle(snap);
    }
    let refs: Vec<&str> = running.iter().map(String::as_str).collect();
    let found = rivals_among(refs);
    format_rivals(&found)
}

#[cfg(not(windows))]
fn detect_running_rivals() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn print_screen_page_tracks_windows_index_movement_and_ignores_guid_pages() {
        let moved = "<PageID>SettingsPageEaseOfAccessAudio</PageID>\
            <Filename>AAA_SystemSettings_Accessibility_UsePrintScreenKeyForSnippingEnabled3</Filename>\
            <SettingIdentity><PageID>SettingsPageDevicesKeyboard</PageID></SettingIdentity>";
        let old = "<Filename>AAA_SystemSettings_Accessibility_UsePrintScreenKeyForSnippingEnabled3</Filename>\
            <SettingIdentity><PageID>SettingsPageEaseOfAccessKeyboard</PageID></SettingIdentity>";
        let guid = "<Filename>AAA_SystemSettings_Accessibility_UsePrintScreenKeyForSnippingEnabled3</Filename>\
            <SettingIdentity><PageID>{6E6DDBCB-9C89-434B-A994-D5F22239523B}</PageID></SettingIdentity></SearchableContent>\
            <SearchableContent><PageID>SettingsPageEaseOfAccessKeyboard</PageID></SearchableContent>";
        let node_page = "<Filename>AAA_SystemSettings_Accessibility_UsePrintScreenKeyForSnippingEnabled3</Filename>\
            <Node Type=\"Page\">SettingsPageDevicesKeyboard</Node></SearchableContent>\
            <SearchableContent><PageID>SettingsPageEaseOfAccessKeyboard</PageID></SearchableContent>";

        assert_eq!(print_screen_page_in(moved), Some(PRINT_SCREEN_PAGE_NEW));
        assert_eq!(print_screen_page_in(old), Some(PRINT_SCREEN_PAGE_OLD));
        assert_eq!(print_screen_page_in(guid), None);
        assert_eq!(print_screen_page_in(node_page), Some(PRINT_SCREEN_PAGE_NEW));
        assert_eq!(
            print_screen_page_from([guid, moved, moved]),
            PRINT_SCREEN_PAGE_NEW
        );
        assert_eq!(print_screen_page_from([old]), PRINT_SCREEN_PAGE_OLD);
        assert_eq!(print_screen_page_from([guid]), PRINT_SCREEN_PAGE_NEW);
    }

    #[test]
    fn switch_name_resource_matches_only_the_snipping_entry() {
        let xml = "<Filename>AAA_SystemSettings_Accessibility_SoundSentry</Filename>\
            <Description>@{windows?ms-resource://X/SoundSentry/Description}</Description>\
            <Filename>AAA_SystemSettings_Accessibility_UsePrintScreenKeyForSnippingEnabled3</Filename>\
            <PageID>SettingsPageDevicesKeyboard</PageID>\
            <Description>@{windows?ms-resource://X/UsePrintScreenKeyForSnippingEnabled3/Description}</Description>";
        assert_eq!(
            switch_name_resource(xml),
            Some("@{windows?ms-resource://X/UsePrintScreenKeyForSnippingEnabled3/Description}")
        );
        assert_eq!(
            switch_name_resource(
                "<Filename>UsePrintScreenKeyForSnippingEnabled</Filename><Description>plain</Description>"
            ),
            None
        );
    }

    #[test]
    fn rivals_detection_matches_known_tools_case_insensitively_once() {
        let matched = rivals_among([
            "System",
            r"C:\Program Files\ShareX\ShareX.EXE",
            "SnagitCapture.exe",
            "Snagit32.exe",
            "snapflare.exe",
            "notlightshot.exe",
        ]);
        let found: Vec<&str> = matched.iter().map(|r| r.name).collect();
        assert_eq!(found, vec!["Snapflare", "ShareX", "Snagit"]);
        assert_eq!(
            format_rivals(&matched).as_deref(),
            Some("Snapflare, ShareX, and Snagit")
        );
        assert_eq!(
            format_rivals(&matched[..2]).as_deref(),
            Some("Snapflare and ShareX")
        );
    }

    #[test]
    fn plain_print_screen_matcher_accepts_canonical_and_short_forms() {
        assert!(is_plain_print_screen("PrintScreen"));
        assert!(is_plain_print_screen("printscreen"));
        assert!(is_plain_print_screen("PrtSc"));
        assert!(is_plain_print_screen("Print Screen"));
        assert!(!is_plain_print_screen("Ctrl+PrintScreen"));
        assert!(!is_plain_print_screen("Ctrl+Shift+S"));
    }
}
