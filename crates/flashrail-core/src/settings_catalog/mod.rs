//! Windows' own settings rows: Settings pages, Windows Security pages, and Control Panel's
//! applets, tasks and consoles, as the platform's settings list (SECTION-CS2 6, 8).
//!
//! The list is built at development time from this PC's Windows by
//! `scripts/windows-settings.py` and embedded here (`resources/windows-settings/list.json`). At an
//! index build it is parsed once; this PC's own Settings pages are laid over it when Windows'
//! files moved (`live`); each row whose `when` does not hold here is dropped (its hardware, its
//! edition, its program, Windows' own condition for it), each check made once per build; and the
//! policy Windows' administrators set is read. Nothing runs at rest.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Deserialize;

use crate::settings_rows::{OpenCommand, SettingsList, SettingsPolicy, SettingsRow};

pub mod cache;
pub mod live;
pub mod pairing;

/// Why a read of Windows' own files was not used: the file is not the one known. Any refusal
/// leaves the built-in rows in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub String);

impl Refused {
    pub fn new(why: &str) -> Refused {
        Refused(why.to_string())
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The list, embedded at build time.
const LIST: &str = include_str!(concat!(
    env!("FLASHRAIL_WORKSPACE_ROOT"),
    "/resources/windows-settings/list.json"
));

/// The Settings app, whose icon a row wears when its own file is missing.
pub const SETTINGS_APP: &str = r"%SystemRoot%\ImmersiveControlPanel\SystemSettings.exe";

/// The address schemes a Windows settings row opens.
pub const SCHEMES: &[&str] = &["ms-settings", "windowsdefender", "ms-availablenetworks"];

/// Whether `url` has the shape a Windows settings address takes (2.6 rule 1): `ms-settings:` and
/// letters, digits, `_` and `-`; `windowsdefender:` alone or with `//` and letters; exactly
/// `ms-availablenetworks:`.
pub fn url_ok(url: &str) -> bool {
    if let Some(rest) = url.strip_prefix("ms-settings:") {
        return rest
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    }
    if let Some(rest) = url.strip_prefix("windowsdefender:") {
        return rest.is_empty()
            || rest
                .strip_prefix("//")
                .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_alphabetic()));
    }
    url == "ms-availablenetworks:"
}

/// An address alias that does something rather than show a page (2.6 rule 2).
pub fn is_action(alias: &str) -> bool {
    let alias = alias.to_ascii_lowercase();
    alias.contains("-launch")
        || alias.contains("prompt")
        || [
            "-action",
            "-direct",
            "-optin",
            "-provisioning",
            "-addphone",
            "-repairtoken",
        ]
        .iter()
        .any(|end| alias.ends_with(end))
}

/// A text of the list: borrowed from the embedded list where it holds no escape, owned where
/// it does (a path's backslashes) or where the live read made it. A field that borrows names
/// `Cow<'a, str>` itself: serde borrows only a field whose type it reads as `Cow`, and an alias
/// is read as a type of its own, copied.
pub type Text<'a> = Cow<'a, str>;

/// A list of texts, each borrowed where it can be: serde borrows a `Cow` field, never the
/// `Cow`s inside a `Vec`, so each element is read through a newtype that borrows its own.
fn texts<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Vec<Text<'de>>, D::Error> {
    #[derive(Deserialize)]
    struct One<'a>(#[serde(borrow)] Cow<'a, str>);
    let all = Vec::<One<'de>>::deserialize(deserializer)?;
    Ok(all.into_iter().map(|one| one.0).collect())
}

/// A text that may be absent, borrowed where it can be (as [`texts`]).
fn maybe_text<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Text<'de>>, D::Error> {
    #[derive(Deserialize)]
    struct One<'a>(#[serde(borrow)] Cow<'a, str>);
    Ok(Option::<One<'de>>::deserialize(deserializer)?.map(|one| one.0))
}

/// The list as the generator writes it. It is read at each index build, so its texts are
/// borrowed from the embedded bytes (CHECK-DELTA-DIFF-CS2 m5): every allocation a read makes is
/// a block the heap keeps after it is freed.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct List<'a> {
    #[serde(default)]
    pub groups: BTreeMap<String, String>,
    #[serde(default, borrow)]
    pub pages: BTreeMap<String, Page<'a>>,
    #[serde(borrow)]
    pub rows: Vec<Row<'a>>,
    #[serde(default, borrow)]
    pub retired: Vec<Row<'a>>,
    /// Pages the list's Windows pairs that the build did not take (a header showed Settings'
    /// front page, or nothing confirmed an address): the live reader never adds a row on one.
    #[serde(default)]
    pub withheld: BTreeSet<String>,
}

/// A Settings page the list confirmed: its address, group, hardware kind, icon and aliases.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Page<'a> {
    #[serde(borrow)]
    pub address: Cow<'a, str>,
    #[serde(borrow)]
    pub group: Cow<'a, str>,
    #[serde(borrow)]
    pub needs: Cow<'a, str>,
    #[serde(borrow)]
    pub icon: Cow<'a, str>,
    #[serde(borrow, deserialize_with = "texts")]
    pub aliases: Vec<Text<'a>>,
}

/// One row of the list.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct Row<'a> {
    #[serde(borrow)]
    pub id: Cow<'a, str>,
    #[serde(borrow)]
    pub key: Cow<'a, str>,
    #[serde(borrow)]
    pub source: Cow<'a, str>,
    #[serde(borrow)]
    pub title: Cow<'a, str>,
    #[serde(borrow)]
    pub area: Cow<'a, str>,
    #[serde(borrow)]
    pub open: Open<'a>,
    #[serde(borrow, deserialize_with = "texts")]
    pub scopes: Vec<Text<'a>>,
    #[serde(default, borrow)]
    pub tuning: Cow<'a, str>,
    /// Today's names of the ids the row holds (M6): matched as its tuning is.
    #[serde(default, borrow)]
    pub kept: Cow<'a, str>,
    #[serde(default, borrow, deserialize_with = "texts")]
    pub formerly: Vec<Text<'a>>,
    #[serde(default)]
    pub when: Vec<When>,
    #[serde(default, borrow)]
    pub icon: Cow<'a, str>,
    #[serde(default, borrow, deserialize_with = "maybe_text")]
    pub page: Option<Text<'a>>,
    #[serde(default, borrow, deserialize_with = "maybe_text")]
    pub reason: Option<Text<'a>>,
}

/// How a row opens, as the list writes it.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(untagged)]
pub enum Open<'a> {
    Url {
        #[serde(borrow)]
        url: Cow<'a, str>,
    },
    Program {
        #[serde(borrow)]
        program: Cow<'a, str>,
        #[serde(borrow)]
        parameters: Cow<'a, str>,
    },
}

impl Default for Open<'_> {
    fn default() -> Self {
        Open::Url {
            url: Text::default(),
        }
    }
}

/// One check a row needs to hold on this PC: a registry key or value, the edition, a kind of
/// hardware or a file; `not` turns it round.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
pub struct When {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub equals: Option<String>,
    #[serde(default)]
    pub view: Option<u32>,
    #[serde(default)]
    pub edition: Option<String>,
    #[serde(default)]
    pub is: Option<String>,
    #[serde(default)]
    pub file: Option<String>,
    #[serde(default)]
    pub not: bool,
}

/// The embedded list, its texts borrowed from it.
pub fn embedded() -> List<'static> {
    serde_json::from_str(LIST).unwrap_or_else(|err| {
        crate::say!("the Windows settings list could not be parsed: {err}");
        List::default()
    })
}

/// What `when` asks of this PC, each answer the machine's (6.2).
pub trait Checks {
    /// Whether the registry key `path` (a full `HKEY_...` path) exists, in the `view` (32 or
    /// 64-bit) Windows' condition names.
    fn key(&self, path: &str, view: u32) -> bool;
    /// The registry value `name` under `path`, as text.
    fn value(&self, path: &str, name: &str, view: u32) -> Option<String>;
    /// `EditionID`.
    fn edition(&self) -> String;
    /// Whether this PC is a `kind`: `mobile`, `pen`, `touch`, `digitizer`, `battery`,
    /// `touchpad` or `domain`.
    fn is(&self, kind: &str) -> bool;
    /// Whether the file at the expanded `path` exists.
    fn file(&self, path: &str) -> bool;
    /// The policy values (6.1).
    fn policy(&self) -> RawPolicy;
}

/// The two policies Windows' administrators set that hide settings (6.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RawPolicy {
    /// `NoControlPanel` nonzero in either hive.
    pub no_control_panel: bool,
    /// `SettingsPageVisibility`, HKLM's when present else HKCU's.
    pub page_visibility: Option<String>,
}

/// Whether `when` holds, by `checks`.
pub fn holds(when: &When, checks: &dyn Checks) -> bool {
    let view = when.view.unwrap_or(64);
    let yes = if let Some(file) = &when.file {
        checks.file(&expand(file))
    } else if let Some(kind) = &when.is {
        checks.is(kind)
    } else if let Some(edition) = &when.edition {
        edition_is(edition, &checks.edition())
    } else if let Some(key) = &when.key {
        match (&when.value, &when.equals) {
            (None, _) => checks.key(key, view),
            (Some(name), None) => checks.value(key, name, view).is_some(),
            (Some(name), Some(want)) => checks
                .value(key, name, view)
                .is_some_and(|have| have.eq_ignore_ascii_case(want)),
        }
    } else {
        true
    };
    yes != when.not
}

/// Whether `EditionID` `have` is the edition `want` names: `home` any Home (`Core`...),
/// `starter` Starter.
fn edition_is(want: &str, have: &str) -> bool {
    match want {
        "home" => have.to_ascii_lowercase().starts_with("core"),
        other => have.eq_ignore_ascii_case(other),
    }
}

/// The neutral policy the raw values become (6.1).
pub fn policy_of(raw: &RawPolicy) -> SettingsPolicy {
    let mut policy = SettingsPolicy::default();
    if raw.no_control_panel {
        policy.hide = vec!["settings".into(), "control-panel".into()];
    }
    if let Some(value) = raw.page_visibility.as_deref() {
        let value = value.trim().to_ascii_lowercase();
        let pages = |rest: &str| -> Vec<Box<str>> {
            rest.split(';')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(|p| format!("page:{p}").into_boxed_str())
                .collect()
        };
        if let Some(rest) = value.strip_prefix("hide:") {
            policy.hide.extend(pages(rest));
        } else if let Some(rest) = value.strip_prefix("showonly:") {
            let mut kept = pages(rest);
            kept.push("home".into());
            policy.only = Some(("settings".into(), kept));
        }
    }
    policy
}

/// `%SystemRoot%` and `%windir%` in `text`, expanded.
pub fn expand(text: &str) -> String {
    crate::icons::expand_env(text)
}

/// The kind label a row of `source` wears.
fn label(source: &str) -> &'static str {
    if source == "settings" {
        "Windows Settings"
    } else {
        "Control Panel"
    }
}

/// The settings list `list` gives on a PC that answers `checks`: rows whose `when` holds, each
/// icon file checked once (a missing one wears the Settings app's), the retired rows, the policy.
pub fn rows_of(list: List<'_>, checks: &dyn Checks) -> SettingsList {
    let icons: RefCell<HashMap<String, Option<Box<str>>>> = RefCell::new(HashMap::new());
    let icon = |file: &str| -> Option<Box<str>> {
        if let Some(held) = icons.borrow().get(file) {
            return held.clone();
        }
        let path = expand(file);
        // `file,index` names one icon of a library: the file is what is checked.
        let on_disk = match path.rsplit_once(',') {
            Some((file, index)) if index.trim().parse::<i32>().is_ok() => file,
            _ => path.as_str(),
        };
        let found = if checks.file(on_disk) {
            Some(path.into_boxed_str())
        } else {
            let app = expand(SETTINGS_APP);
            checks.file(&app).then(|| app.into_boxed_str())
        };
        icons.borrow_mut().insert(file.to_string(), found.clone());
        found
    };
    let shaped = |row: Row<'_>| -> SettingsRow {
        let tuning: Vec<&str> = [&*row.tuning, &*row.kept]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect();
        // Modern Windows Settings (`ms-settings:*`) pages always wear Windows Settings' own
        // gear icon (`SystemSettings.exe`) rather than legacy Vista/Win7 Control Panel DLLs
        // like `themecpl.dll` or `sysdm.cpl`. Windows Security (`windowsdefender:`) and Control
        // Panel applets keep their own specific icons.
        let is_windows_settings_page = row.source == "settings"
            && matches!(
                &row.open,
                Open::Url { url } if url.get(..12).is_some_and(|p| p.eq_ignore_ascii_case("ms-settings:"))
            );
        SettingsRow {
            id: row.id.into(),
            source: label(&row.source).into(),
            title: row.title.into(),
            area: row.area.into(),
            tuning: tuning.join(";").into(),
            open: match row.open {
                Open::Url { url } => OpenCommand::Url(url.into()),
                Open::Program {
                    program,
                    parameters,
                } => OpenCommand::Program {
                    program: expand(&program).into(),
                    parameters: expand(&parameters).into(),
                },
            },
            scopes: row.scopes.into_iter().map(Into::into).collect(),
            formerly: row.formerly.into_iter().map(Into::into).collect(),
            icon: if is_windows_settings_page {
                icon(SETTINGS_APP)
            } else if row.icon.is_empty() {
                None
            } else {
                icon(&row.icon)
            },
        }
    };
    let rows = list
        .rows
        .into_iter()
        .filter(|row| row.when.iter().all(|w| holds(w, checks)))
        .map(shaped)
        .collect();
    let retired = list.retired.into_iter().map(shaped).collect();
    SettingsList {
        rows,
        retired,
        policy: policy_of(&checks.policy()),
    }
}

/// This PC's settings list: the embedded list with this PC's Settings pages laid over it when
/// Windows' files moved (`live`), checked by this PC.
#[cfg(windows)]
pub fn settings_list(live: &live::Live) -> SettingsList {
    let mut list = embedded();
    if let Some(difference) = live.difference(&list, &live::RealFiles, &live::Paths::real()) {
        difference.apply(&mut list);
    }
    rows_of(list, &RealChecks::default())
}

/// This PC's settings rows as the index holds them, for a person with no state on any: what the
/// cases and probes that search the real list read.
#[cfg(windows)]
pub fn records_here() -> Vec<crate::registry::CommandRecord> {
    crate::settings_rows::records(settings_list(&live::Live::default()), &Default::default())
}

/// The machine's answers, each asked once for the index build it is made for.
#[cfg(windows)]
#[derive(Default)]
pub struct RealChecks {
    asked: RefCell<HashMap<String, bool>>,
    values: RefCell<HashMap<String, Option<String>>>,
}

#[cfg(windows)]
impl RealChecks {
    fn once(&self, key: String, ask: impl FnOnce() -> bool) -> bool {
        if let Some(answer) = self.asked.borrow().get(&key) {
            return *answer;
        }
        let answer = ask();
        self.asked.borrow_mut().insert(key, answer);
        answer
    }
}

#[cfg(windows)]
fn hive_of(path: &str) -> Option<(windows::Win32::System::Registry::HKEY, &str)> {
    use windows::Win32::System::Registry::{
        HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, HKEY_USERS,
    };
    let (hive, rest) = path.split_once('\\')?;
    let hive = match hive.to_ascii_uppercase().as_str() {
        "HKEY_LOCAL_MACHINE" | "HKLM" => HKEY_LOCAL_MACHINE,
        "HKEY_CURRENT_USER" | "HKCU" => HKEY_CURRENT_USER,
        "HKEY_CLASSES_ROOT" | "HKCR" => HKEY_CLASSES_ROOT,
        "HKEY_USERS" | "HKU" => HKEY_USERS,
        _ => return None,
    };
    Some((hive, rest))
}

#[cfg(windows)]
fn view_flag(view: u32) -> windows::Win32::System::Registry::REG_SAM_FLAGS {
    use windows::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};
    if view == 32 {
        KEY_WOW64_32KEY
    } else {
        KEY_WOW64_64KEY
    }
}

/// What one ask for a registry value answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    /// The value, this many bytes of the buffer.
    Read(u32),
    /// The buffer is too small: the value holds this many bytes.
    More(u32),
    Failed,
}

/// The first buffer a registry value is asked into.
const FIRST_ASK: usize = 1024;

/// A value of a size not known before it is read: asked into [`FIRST_ASK`] bytes, and again at
/// the size the call answers while it says there is more (a `SettingsPageVisibility` list
/// runs past 511 characters). A value that keeps growing between asks is not read.
#[cfg_attr(not(windows), allow(dead_code))]
fn read_sized(mut ask: impl FnMut(&mut [u8]) -> Asked) -> Option<Vec<u8>> {
    let mut buffer = vec![0u8; FIRST_ASK];
    for _ in 0..4 {
        match ask(&mut buffer) {
            Asked::Read(size) => {
                buffer.truncate(size as usize);
                return Some(buffer);
            }
            Asked::More(size) if size as usize > buffer.len() => {
                buffer = vec![0u8; size as usize];
            }
            Asked::More(_) | Asked::Failed => return None,
        }
    }
    None
}

#[cfg(windows)]
fn registry_text(path: &str, name: &str, view: u32) -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_MORE_DATA;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, KEY_QUERY_VALUE, REG_DWORD,
        REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
    };
    let (hive, sub) = hive_of(path)?;
    let mut key = HKEY::default();
    // SAFETY: a wide path alive for the call and a local handle the call fills.
    let opened = unsafe {
        RegOpenKeyExW(
            hive,
            &HSTRING::from(sub),
            Some(0),
            KEY_QUERY_VALUE | view_flag(view),
            &mut key,
        )
    };
    if opened.is_err() {
        return None;
    }
    let mut kind = REG_VALUE_TYPE::default();
    let wide_name = HSTRING::from(name);
    let read = read_sized(|buffer| {
        let mut size = buffer.len() as u32;
        // SAFETY: an open key, a wide name alive for the call, a buffer of the size stated.
        let read = unsafe {
            RegQueryValueExW(
                key,
                &wide_name,
                None,
                Some(&mut kind),
                Some(buffer.as_mut_ptr()),
                Some(&mut size),
            )
        };
        if read == ERROR_MORE_DATA {
            Asked::More(size)
        } else if read.is_err() {
            Asked::Failed
        } else {
            Asked::Read(size)
        }
    });
    // SAFETY: the key opened above, closed once.
    let _ = unsafe { RegCloseKey(key) };
    let buffer = read?;
    if kind == REG_DWORD && buffer.len() >= 4 {
        return Some(u32::from_le_bytes([buffer[0], buffer[1], buffer[2], buffer[3]]).to_string());
    }
    if kind == REG_SZ || kind == REG_EXPAND_SZ {
        let wide: Vec<u16> = buffer
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        return Some(String::from_utf16_lossy(&wide));
    }
    Some(String::new())
}

#[cfg(windows)]
fn registry_key(path: &str, view: u32) -> bool {
    use windows::core::HSTRING;
    use windows::Win32::System::Registry::{RegCloseKey, RegOpenKeyExW, HKEY, KEY_READ};
    let Some((hive, sub)) = hive_of(path) else {
        return false;
    };
    let mut key = HKEY::default();
    // SAFETY: a wide path alive for the call and a local handle the call fills.
    let opened = unsafe {
        RegOpenKeyExW(
            hive,
            &HSTRING::from(sub),
            Some(0),
            KEY_READ | view_flag(view),
            &mut key,
        )
    };
    if opened.is_err() {
        return false;
    }
    // SAFETY: the key opened above, closed once.
    let _ = unsafe { RegCloseKey(key) };
    true
}

#[cfg(windows)]
impl Checks for RealChecks {
    fn key(&self, path: &str, view: u32) -> bool {
        self.once(format!("key {view} {path}"), || registry_key(path, view))
    }

    fn value(&self, path: &str, name: &str, view: u32) -> Option<String> {
        let at = format!("{view} {path} {name}");
        if let Some(held) = self.values.borrow().get(&at) {
            return held.clone();
        }
        let value = registry_text(path, name, view);
        self.values.borrow_mut().insert(at, value.clone());
        value
    }

    fn edition(&self) -> String {
        self.value(
            r"HKEY_LOCAL_MACHINE\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "EditionID",
            64,
        )
        .unwrap_or_default()
    }

    fn is(&self, kind: &str) -> bool {
        self.once(format!("is {kind}"), || machine_is(kind))
    }

    fn file(&self, path: &str) -> bool {
        self.once(format!("file {path}"), || {
            use windows::core::HSTRING;
            use windows::Win32::Storage::FileSystem::{
                GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
            };
            // SAFETY: a wide path alive for the call.
            let attributes = unsafe { GetFileAttributesW(&HSTRING::from(path)) };
            attributes != INVALID_FILE_ATTRIBUTES
        })
    }

    fn policy(&self) -> RawPolicy {
        let explorer = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\Explorer";
        let in_hive = |hive: &str, name: &str| self.value(&format!(r"{hive}\{explorer}"), name, 64);
        let no_control_panel = ["HKEY_LOCAL_MACHINE", "HKEY_CURRENT_USER"]
            .iter()
            .any(|hive| in_hive(hive, "NoControlPanel").is_some_and(|v| v != "0" && !v.is_empty()));
        let page_visibility = in_hive("HKEY_LOCAL_MACHINE", "SettingsPageVisibility")
            .or_else(|| in_hive("HKEY_CURRENT_USER", "SettingsPageVisibility"));
        RawPolicy {
            no_control_panel,
            page_visibility,
        }
    }
}

/// One machine check of 6.2.
#[cfg(windows)]
fn machine_is(kind: &str) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_DIGITIZER};
    // SAFETY: takes an index and returns a number.
    let digitizer = || unsafe { GetSystemMetrics(SM_DIGITIZER) } as u32;
    match kind {
        "mobile" => {
            use windows::Win32::System::Power::{
                PlatformRoleMobile, PlatformRoleSlate, PowerDeterminePlatformRoleEx,
                POWER_PLATFORM_ROLE_V2,
            };
            // SAFETY: takes a version and returns a role.
            let role = unsafe { PowerDeterminePlatformRoleEx(POWER_PLATFORM_ROLE_V2) };
            role == PlatformRoleMobile || role == PlatformRoleSlate
        }
        // NID_INTEGRATED_PEN, NID_EXTERNAL_PEN.
        "pen" => digitizer() & 0x0C != 0,
        // NID_INTEGRATED_TOUCH, NID_EXTERNAL_TOUCH.
        "touch" => digitizer() & 0x03 != 0,
        "digitizer" => digitizer() & 0x0F != 0,
        "battery" => {
            use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
            let mut status = SYSTEM_POWER_STATUS::default();
            // SAFETY: a local the call fills.
            if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
                return true;
            }
            status.BatteryFlag != 128 && status.BatteryFlag != 255
        }
        "touchpad" => touchpad_present(),
        "domain" => {
            use windows::core::PWSTR;
            use windows::Win32::System::SystemInformation::{
                ComputerNameDnsDomain, GetComputerNameExW,
            };
            let mut buffer = [0u16; 256];
            let mut size = buffer.len() as u32;
            // SAFETY: a buffer of the size stated, filled by the call.
            let ok = unsafe {
                GetComputerNameExW(
                    ComputerNameDnsDomain,
                    Some(PWSTR(buffer.as_mut_ptr())),
                    &mut size,
                )
            };
            ok.is_ok() && size > 0
        }
        _ => true,
    }
}

/// Whether a touchpad is present: `SPI_GETTOUCHPADPARAMETERS`' `touchpadPresent`; a Windows that
/// refuses the call counts as having one, so the rows show.
#[cfg(windows)]
fn touchpad_present() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SYSTEM_PARAMETERS_INFO_ACTION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    // TOUCHPAD_PARAMETERS (version 1), eleven 32-bit fields: versionNumber, maxSupportedContacts,
    // legacyTouchpadFeatures, two words of bit fields (the first's lowest bit touchpadPresent),
    // then six more; the call takes exactly its size.
    let mut parameters = [0u32; 11];
    parameters[0] = 1;
    // SAFETY: a buffer of TOUCHPAD_PARAMETERS' size, which is passed.
    let ok = unsafe {
        SystemParametersInfoW(
            SYSTEM_PARAMETERS_INFO_ACTION(0x00AE),
            std::mem::size_of_val(&parameters) as u32,
            Some(parameters.as_mut_ptr().cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if ok.is_err() {
        return true;
    }
    parameters[3] & 1 != 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_rows::{OpenCommand, SettingsRow};

    /// A PC that answers every check from a table; anything not in it holds. A `no` entry
    /// written `64:<text>` is missing only from that registry view.
    #[derive(Default)]
    struct Table {
        no: Vec<String>,
        values: HashMap<String, String>,
        edition: String,
        policy: RawPolicy,
    }

    impl Checks for Table {
        fn key(&self, path: &str, view: u32) -> bool {
            let in_view = format!("{view}:");
            !self.no.iter().any(|n| match n.strip_prefix(&in_view) {
                Some(text) => path.contains(text),
                None => !n.starts_with("32:") && !n.starts_with("64:") && path.contains(n.as_str()),
            })
        }
        fn value(&self, path: &str, name: &str, _view: u32) -> Option<String> {
            self.values.get(&format!("{path}|{name}")).cloned()
        }
        fn edition(&self) -> String {
            self.edition.clone()
        }
        fn is(&self, kind: &str) -> bool {
            !self.no.iter().any(|n| n == kind)
        }
        fn file(&self, path: &str) -> bool {
            !self
                .no
                .iter()
                .any(|n| path.to_lowercase().ends_with(&n.to_lowercase()))
        }
        fn policy(&self) -> RawPolicy {
            self.policy.clone()
        }
    }

    fn all_hold() -> Table {
        Table {
            edition: "Professional".into(),
            ..Table::default()
        }
    }

    fn rows(checks: &dyn Checks) -> Vec<SettingsRow> {
        rows_of(embedded(), checks).rows
    }

    fn titled<'a>(rows: &'a [SettingsRow], title: &str) -> Option<&'a SettingsRow> {
        rows.iter().find(|r| &*r.title == title)
    }

    /// L1: every shipped row opens by an allowed form, read back with the product's own parser;
    /// addresses of another scheme or shape are refused. That a program exists here is not
    /// asserted.
    #[test]
    fn every_shipped_row_opens_by_an_allowed_form() {
        let list = rows_of(embedded(), &all_hold());
        assert!(list.rows.len() > 1000, "{} rows", list.rows.len());
        for row in list.rows.iter().chain(list.retired.iter()) {
            match OpenCommand::parse(&row.open.entrypoint()) {
                Some(OpenCommand::Url(url)) => {
                    assert!(url_ok(&url), "{}: {url}", row.id);
                    let scheme = crate::reach::scheme_of(&url).expect("a scheme");
                    assert!(SCHEMES.contains(&scheme.as_str()), "{}: {url}", row.id);
                }
                Some(OpenCommand::Program {
                    program,
                    parameters,
                }) => {
                    assert!(
                        program.contains(":\\") && program.to_lowercase().ends_with(".exe"),
                        "{}: {program}",
                        row.id
                    );
                    assert!(
                        !parameters.contains('"') && !parameters.contains('\t'),
                        "{}",
                        row.id
                    );
                }
                None => panic!("{} does not parse: {}", row.id, row.open.entrypoint()),
            }
        }
        for refused in [
            "javascript:alert(1)",
            "windowsdefender://a;b",
            "ms-settings:a b",
        ] {
            assert!(!url_ok(refused), "{refused} passed");
        }
    }

    /// L2: no id twice across rows, their former ids and the retired rows.
    #[test]
    fn ids_are_distinct_across_rows_formerly_and_retired() {
        let list = embedded();
        let mut seen = std::collections::HashSet::new();
        for row in list.rows.iter().chain(list.retired.iter()) {
            for id in std::iter::once(&row.id).chain(row.formerly.iter()) {
                assert!(seen.insert(id.clone()), "{id} twice");
            }
        }
    }

    /// m5: the embedded list's texts are borrowed from it, not copied, where they hold no
    /// escape: every row's id, key, title, area, scopes and former ids.
    #[test]
    fn the_embedded_lists_texts_are_borrowed() {
        let list = embedded();
        let borrowed = |text: &Text<'_>| matches!(text, Cow::Borrowed(_));
        let copied: Vec<&str> = list
            .rows
            .iter()
            .chain(list.retired.iter())
            .filter(|r| {
                ![&r.id, &r.key, &r.title, &r.area].into_iter().all(borrowed)
                    || !r.scopes.iter().chain(r.formerly.iter()).all(borrowed)
            })
            .map(|r| &*r.title)
            .collect();
        assert!(list.rows.len() > 1000, "{} rows", list.rows.len());
        assert!(
            copied.is_empty(),
            "rows whose texts were copied: {copied:?}"
        );
    }

    /// L3: every id the list ever shipped is a row's id, a former id or retired.
    #[test]
    fn every_id_ever_shipped_is_accounted_for() {
        let list = embedded();
        let held: std::collections::HashSet<&str> = list
            .rows
            .iter()
            .chain(list.retired.iter())
            .flat_map(|r| std::iter::once(&*r.id).chain(r.formerly.iter().map(|f| &**f)))
            .collect();
        let text = std::fs::read_to_string(concat!(
            env!("FLASHRAIL_WORKSPACE_ROOT"),
            "/resources/windows-settings/history.json"
        ))
        .expect("history.json");
        let history: serde_json::Value = serde_json::from_str(&text).expect("parses");
        let ids = history["ids"].as_object().expect("ids");
        assert!(ids.len() >= 298, "{} ids", ids.len());
        for id in ids.keys() {
            assert!(held.contains(id.as_str()), "{id} left with no row");
        }
    }

    /// L4: the list holds Windows' own names, areas and opens, and today's names still find the
    /// rows that took their ids.
    #[test]
    fn the_list_holds_windows_names() {
        let all = rows(&all_hold());
        let night = titled(&all, "Night light").expect("Night light");
        assert_eq!(&*night.area, "System");
        assert_eq!(
            night.open,
            OpenCommand::Url("ms-settings:nightlight".into())
        );
        assert_eq!(
            &*titled(&all, "Filter keys").expect("Filter keys").area,
            "Accessibility"
        );
        let lid = titled(&all, "Change what closing the lid does").expect("the lid task");
        assert_eq!(&*lid.area, "Power Options");
        assert_eq!(&*lid.source, "Control Panel");
        assert_eq!(
            &*titled(&all, "Windows Defender Firewall")
                .expect("the firewall")
                .source,
            "Control Panel"
        );
        assert_eq!(
            &*titled(&all, "Account protection")
                .expect("account protection")
                .area,
            "Windows Security"
        );
        let shared = titled(&all, "Shared Folders").expect("Shared Folders");
        assert!(
            matches!(&shared.open, OpenCommand::Program { parameters, .. } if parameters.ends_with("fsmgmt.msc"))
        );
        assert!(
            all.iter()
                .any(|r| r.tuning.split(';').any(|w| w == "Nearby Share Settings")),
            "today's \"Nearby Share Settings\" finds no row"
        );
        assert!(!all.iter().any(|r| r.title.starts_with('@')));
        assert!(!all
            .iter()
            .any(|r| r.title.to_lowercase().starts_with("ip security")));
    }

    /// L5: the rows wear their marks: Sound's page its applet, Display's its, the webcam and the
    /// microphone privacy pages one mark, twenty marks at least; and on a Windows client every
    /// mark the list names is there.
    #[test]
    fn the_rows_wear_their_marks() {
        let list = embedded();
        let icon = |page: &str| list.pages[page].icon.to_lowercase();
        assert!(
            icon("SettingsPageAudio").ends_with("mmsys.cpl"),
            "{}",
            icon("SettingsPageAudio")
        );
        assert!(icon("SettingsPagePCSystemDisplay").ends_with("desk.cpl"));
        assert_eq!(
            icon("SettingsPagePrivacyWebcam"),
            icon("SettingsPagePrivacyMicrophone")
        );
        let marks: std::collections::HashSet<&str> = list.rows.iter().map(|r| &*r.icon).collect();
        assert!(marks.len() >= 20, "{} marks", marks.len());
        // A library of icons names the one it means: its first is a blank square.
        for row in &list.rows {
            let mark = row.icon.to_lowercase();
            assert!(
                !(mark.ends_with("imageres.dll") || mark.ends_with("shell32.dll")),
                "{} wears {}'s first icon",
                row.title,
                row.icon
            );
        }
        // `file,index` is checked by its file and kept whole.
        let here = Table {
            no: vec![",-149".into()],
            ..all_hold()
        };
        let system = rows(&here)
            .into_iter()
            .find(|r| &*r.title == "Task Manager" && &*r.source == "Control Panel")
            .expect("the Task Manager task");
        assert!(
            system
                .icon
                .as_deref()
                .is_some_and(|icon| icon.to_lowercase().ends_with("imageres.dll,-149")),
            "{:?}",
            system.icon
        );
        // Modern Windows Settings (`ms-settings:`) rows wear the Windows Settings gear icon,
        // while Windows Security (`windowsdefender:`) keeps SecurityHealthSystray.exe.
        let hide_profile = rows(&all_hold())
            .into_iter()
            .find(|r| &*r.title == "Hide your account profile information")
            .expect("Hide your account profile information row");
        assert!(
            hide_profile
                .icon
                .as_deref()
                .is_some_and(|icon| icon.to_lowercase().ends_with("systemsettings.exe")),
            "ms-settings row should wear SystemSettings.exe, got {:?}",
            hide_profile.icon
        );
        let security = rows(&all_hold())
            .into_iter()
            .find(|r| matches!(&r.open, OpenCommand::Url(u) if u.starts_with("windowsdefender:")))
            .expect("a Windows Security row");
        assert!(
            security
                .icon
                .as_deref()
                .is_some_and(|icon| icon.to_lowercase().ends_with("securityhealthsystray.exe")),
            "windowsdefender row should keep SecurityHealthSystray.exe, got {:?}",
            security.icon
        );
        if !crate::system::is_windows_client() {
            eprintln!("NOT RUN: a Windows Server has a different set of applets");
            return;
        }
        let pages: std::collections::HashSet<&str> =
            list.pages.values().map(|p| &*p.icon).collect();
        for mark in pages {
            assert!(
                std::path::Path::new(&expand(mark)).is_file(),
                "{mark} is not here"
            );
        }
    }

    /// C1: a row shows only where Windows would show it: the lid task on a mobile PC; Edit group
    /// policy off Home and with its console; an IME task with its layout; Tablet PC Settings
    /// with a digitizer; BitLocker off Home; Indexing Options by its 32-bit key; Pen and Touch
    /// with a pen; a task where its applet shows; the touchpad page with a touchpad.
    #[test]
    fn a_row_shows_only_where_windows_would() {
        let with = |no: &[&str], edition: &str, values: &[(&str, &str)]| {
            let table = Table {
                no: no.iter().map(|s| s.to_string()).collect(),
                edition: edition.into(),
                values: values
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                ..Table::default()
            };
            rows(&table)
        };
        let lid = "Change what closing the lid does";
        assert!(
            titled(&with(&["mobile"], "Professional", &[]), lid).is_none(),
            "the lid off a laptop"
        );
        assert!(
            titled(&with(&[], "Professional", &[]), lid).is_some(),
            "no lid on a laptop"
        );
        let policy = "Edit group policy";
        assert!(
            titled(&with(&[], "Core", &[]), policy).is_none(),
            "group policy on Home"
        );
        assert!(
            titled(&with(&["gpedit.msc"], "Professional", &[]), policy).is_none(),
            "no console"
        );
        assert!(
            titled(&with(&[], "Professional", &[]), policy).is_some(),
            "group policy on Pro"
        );
        assert!(titled(
            &with(&["digitizer"], "Professional", &[]),
            "Tablet PC Settings"
        )
        .is_none());
        assert!(titled(&with(&[], "Professional", &[]), "Tablet PC Settings").is_some());
        // BitLocker shows on Professional though none of its COM classes is registered in HKCR
        // (this PC), and not on Home (CHECK-DELTA-DIFF-CS2 M2).
        let no_classes = with(&["HKEY_CLASSES_ROOT"], "Professional", &[]);
        for bitlocker in ["BitLocker Drive Encryption", "Manage BitLocker"] {
            assert!(
                titled(&no_classes, bitlocker).is_some(),
                "{bitlocker} hidden on Professional"
            );
            assert!(
                titled(&with(&[], "Core", &[]), bitlocker).is_none(),
                "{bitlocker} on Home"
            );
        }
        // Indexing Options is registered only in the 32-bit view.
        let indexing = "{87D66A43-7B11-4A28-9811-C86EE395ACF7}";
        assert!(
            titled(
                &with(&[&format!("64:{indexing}")], "Professional", &[]),
                "Indexing Options"
            )
            .is_some(),
            "Indexing Options hidden with only its 32-bit key"
        );
        assert!(
            titled(
                &with(&[&format!("32:{indexing}")], "Professional", &[]),
                "Indexing Options"
            )
            .is_none(),
            "Indexing Options with no key in its view"
        );
        // Pen and Touch with a pen only; Mobility Center's tasks where it shows (m2).
        assert!(
            titled(&with(&["pen"], "Professional", &[]), "Pen and Touch").is_none(),
            "Pen and Touch with no pen"
        );
        assert!(
            titled(
                &with(&["mobile"], "Professional", &[]),
                "Adjust commonly used mobility settings"
            )
            .is_none(),
            "a Mobility Center task off a laptop"
        );
        // One title and one open under conditions that exclude each other: one row on any PC (m1).
        for (pc, no) in [("a desktop", &["mobile"][..]), ("a laptop", &[][..])] {
            let clicks = with(no, "Professional", &[])
                .iter()
                .filter(|r| &*r.title == "Change mouse click settings")
                .count();
            assert_eq!(clicks, 1, "Change mouse click settings on {pc}");
        }
        let touchpad = |all: &[SettingsRow]| {
            all.iter()
                .any(|r| r.open == OpenCommand::Url("ms-settings:devices-touchpad".into()))
        };
        assert!(
            !touchpad(&with(&["touchpad"], "Professional", &[])),
            "a touchpad page with none"
        );
        assert!(touchpad(&with(&[], "Professional", &[])));
        // An IME task needs its layout's value under the user's profile.
        let ime = embedded()
            .rows
            .into_iter()
            .find(|r| {
                r.when
                    .iter()
                    .any(|w| w.key.as_deref().is_some_and(|k| k.contains("User Profile")))
            })
            .expect("an IME task");
        let check = ime
            .when
            .iter()
            .find(|w| w.value.is_some())
            .expect("its value check");
        let at = format!(
            "{}|{}",
            check.key.as_deref().unwrap_or_default(),
            check.value.as_deref().unwrap_or_default()
        );
        assert!(
            titled(&with(&[], "Professional", &[]), &ime.title).is_none(),
            "an IME task with no IME"
        );
        assert!(titled(&with(&[], "Professional", &[(&at, "1")]), &ime.title).is_some());
    }

    /// P2: `SettingsPageVisibility` hides pages by any of their names (a page hidden as Display
    /// hides Night light, on the same page), or shows only some; a value with neither prefix
    /// hides nothing; Settings home stays.
    #[test]
    fn settings_page_visibility_hides_and_shows_only() {
        let all = rows(&all_hold());
        let night = titled(&all, "Night light").expect("Night light");
        let hide = policy_of(&RawPolicy {
            page_visibility: Some(" HIDE:Display;bluetooth ".into()),
            ..RawPolicy::default()
        });
        assert!(
            !hide.allows(&night.scopes),
            "Night light shows with Display hidden"
        );
        let home = all
            .iter()
            .find(|r| r.scopes.iter().any(|s| &**s == "home"))
            .expect("home");
        assert!(hide.allows(&home.scopes));
        let only = policy_of(&RawPolicy {
            page_visibility: Some("ShowOnly:windowsupdate".into()),
            ..RawPolicy::default()
        });
        assert!(!only.allows(&night.scopes));
        assert!(
            only.allows(&home.scopes),
            "Settings home hidden by show-only"
        );
        let update = all
            .iter()
            .find(|r| r.scopes.iter().any(|s| &**s == "page:windowsupdate"))
            .expect("a Windows Update row");
        assert!(only.allows(&update.scopes));
        let neither = policy_of(&RawPolicy {
            page_visibility: Some("display".into()),
            ..RawPolicy::default()
        });
        assert!(
            neither.allows(&night.scopes),
            "a value with no prefix hid a page"
        );
        let lid = titled(&all, "Change what closing the lid does").expect("lid");
        assert!(only.allows(&lid.scopes), "show-only reached Control Panel");
    }

    /// m7: a registry value longer than the first buffer is asked for again at its own size and
    /// read whole (a `SettingsPageVisibility` list of 3,000 bytes); one that keeps growing, or a
    /// failed ask, reads as no value.
    #[test]
    fn a_value_longer_than_the_first_buffer_is_read_whole() {
        let value: Vec<u8> = (0..3000u32).map(|n| (n % 251) as u8).collect();
        let mut asks = 0;
        let read = read_sized(|buffer| {
            asks += 1;
            if buffer.len() < value.len() {
                return Asked::More(value.len() as u32);
            }
            buffer[..value.len()].copy_from_slice(&value);
            Asked::Read(value.len() as u32)
        });
        assert!(
            read.as_deref() == Some(&value[..]),
            "a 3000-byte value is not read whole: {:?} bytes read",
            read.map(|bytes| bytes.len())
        );
        assert_eq!(asks, 2);
        let mut growing = 2000;
        assert_eq!(
            read_sized(|_| {
                growing += 1000;
                Asked::More(growing)
            }),
            None
        );
        assert_eq!(read_sized(|_| Asked::Failed), None);
    }

    /// O3: Windows' parameter text reaches the shell whole: for every program row, the request
    /// `opener::start_request` makes carries the row's program and its parameters byte for byte
    /// (`cscui.dll ,2` among them), never split and quoted again.
    #[test]
    fn windows_parameters_reach_the_shell_whole() {
        let mut programs = 0;
        let mut spaced = false;
        for row in rows(&all_hold()) {
            if let OpenCommand::Program {
                program,
                parameters,
            } = &row.open
            {
                let request = crate::opener::start_request(program, parameters);
                assert_eq!(request.file, **program, "{}", row.id);
                assert_eq!(request.parameters, **parameters, "{}", row.id);
                assert_eq!(request.verb, None);
                programs += 1;
                spaced |= parameters.ends_with("cscui.dll ,2");
            }
        }
        assert!(programs > 200, "{programs} program rows");
        assert!(spaced, "no row passes `cscui.dll ,2`");
    }

    /// C2: this PC's checks, read twice alike (the real half of the seam): a desktop with no pen,
    /// an edition by name, and a file that is there only where it is.
    #[test]
    #[cfg(windows)]
    fn this_pcs_checks_read_the_same_twice() {
        let ask = || {
            let real = RealChecks::default();
            (
                real.is("mobile"),
                real.is("pen"),
                real.edition(),
                real.file(&expand(r"%SystemRoot%\System32\gpedit.msc")),
                real.policy(),
            )
        };
        let first = ask();
        println!("this PC: {first:?}");
        assert_eq!(first, ask());
        assert!(
            !first.0 && !first.1,
            "this desktop reads as mobile or with a pen"
        );
        assert!(!first.2.is_empty(), "this Windows names no edition");
        let console = expand(r"%SystemRoot%\System32\gpedit.msc");
        assert_eq!(first.3, std::path::Path::new(&console).exists());
    }

    /// R5: this PC's `SystemSettings.dll`, paired here, gives the capture's table exactly (151
    /// pages, 225 addresses, 271 strings). NOT RUN when the DLL is not the captured one.
    #[test]
    #[cfg(windows)]
    fn this_pcs_pairing_equals_the_capture() {
        use sha2::Digest;
        let capture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("FLASHRAIL_WORKSPACE_ROOT"),
                "/resources/windows-settings/capture.json"
            ))
            .expect("capture.json"),
        )
        .expect("parses");
        let dll = live::Paths::real().dll;
        let bytes = std::fs::read(&dll).expect("SystemSettings.dll");
        let hash = format!("{:x}", sha2::Sha256::digest(&bytes));
        if capture["sources"]["dll"]["sha256"] != hash.as_str() {
            println!("NOT RUN: this PC's SystemSettings.dll is not the captured one");
            return;
        }
        let table = pairing::pair_pages(&bytes).expect("pairs");
        let pages: BTreeMap<String, Vec<String>> = table
            .pages
            .iter()
            .map(|(p, a)| (p.to_string(), a.iter().map(|x| x.to_string()).collect()))
            .collect();
        assert_eq!(serde_json::json!(pages), capture["pairing"]);
        let strings: Vec<&str> = table.strings.iter().map(|s| &**s).collect();
        assert_eq!(serde_json::json!(strings), capture["addresses"]);
        assert_eq!((pages.len(), strings.len()), (151, 271));
        assert_eq!(
            pages
                .values()
                .flatten()
                .collect::<std::collections::HashSet<_>>()
                .len(),
            225
        );
    }

    /// R8: on this PC the live read uses Windows' files (it does not fall back), and where those
    /// files are the captured ones it finds no built-in row missing, no name changed and no row
    /// added: every refusal the build recorded holds (CHECK-DELTA-DIFF-CS2 M1). The module list
    /// half is the source check in `tests/core/settings.rs`.
    #[test]
    #[cfg(windows)]
    fn the_live_read_reads_this_pcs_files() {
        let list = embedded();
        let live = live::Live::default();
        let difference = live
            .difference(&list, &live::RealFiles, &live::Paths::real())
            .expect("the live read fell back on this PC");
        use sha2::Digest;
        let capture: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(concat!(
                env!("FLASHRAIL_WORKSPACE_ROOT"),
                "/resources/windows-settings/capture.json"
            ))
            .expect("capture.json"),
        )
        .expect("parses");
        let same = |path: &std::path::Path, want: &serde_json::Value| {
            std::fs::read(path)
                .map(|b| {
                    format!("{:x}", sha2::Sha256::digest(&b)) == want.as_str().unwrap_or_default()
                })
                .unwrap_or(false)
        };
        let cache = capture["sources"]["cache"]["path"]
            .as_str()
            .unwrap_or_default();
        if !same(
            std::path::Path::new(cache),
            &capture["sources"]["cache"]["sha256"],
        ) || !same(
            &live::Paths::real().dll,
            &capture["sources"]["dll"]["sha256"],
        ) {
            println!("NOT RUN: this PC's cache or DLL is not the captured one");
            return;
        }
        assert!(
            difference.lacking.is_empty(),
            "rows this PC lacks: {:?}",
            difference.lacking
        );
        assert!(
            difference.renamed.is_empty(),
            "names changed: {:?}",
            difference.renamed
        );
        let added: Vec<(&str, &str)> = difference
            .added
            .iter()
            .map(|r| (&*r.title, r.page.as_deref().unwrap_or_default()))
            .collect();
        assert!(added.is_empty(), "rows the build refused, added: {added:?}");
        assert!(
            difference.held_bytes() < 64 * 1024,
            "the remembered difference holds {} bytes",
            difference.held_bytes()
        );
    }
}
