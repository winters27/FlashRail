//! Reads the header of every Settings and Windows Security page the Windows settings list opens
//! (SECTION-CS2 2.8): opens each address on this screen, one at a time, reads the page's title
//! through UI Automation, and writes `target/windows-settings/headers.json` for
//! `scripts/windows-settings.py --take-headers`.
//!
//! It opens windows on the person's screen, so it runs only with `FLASHRAIL_CONFIRM_HEADERS=yes`,
//! set on Brandon's yes (D268). `FLASHRAIL_HEADER_SPIKE=1` opens only the three spike addresses
//! (2.8) and prints the text elements near the top of each window, to find the title.
//!
//!     cargo test --test probes probe_settings_headers -- --ignored --nocapture

#![cfg(windows)]

use std::time::{Duration, Instant};

use windows::core::{Interface, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomationElement, TreeScope_Descendants,
    UIA_TextControlTypeId,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowRect, GetWindowTextW, IsWindowVisible, PostMessageW, SW_SHOWNORMAL,
    WM_CLOSE,
};

/// What the probe reads a page by: a window whose title is one of these.
const WINDOWS: &[&str] = &["Settings", "Windows Security"];

/// The three addresses the spike opens first (2.8).
const SPIKE: &[&str] = &[
    "ms-settings:display",
    "ms-settings:nightlight",
    "windowsdefender://Threat",
];

fn top_windows() -> Vec<(isize, String)> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> windows::core::BOOL {
        // SAFETY: `found` is the vector handed to EnumWindows below, alive for its call.
        let found = unsafe { &mut *(found.0 as *mut Vec<(isize, String)>) };
        let mut title = [0u16; 256];
        // SAFETY: a live handle from the enumeration and a buffer of its stated size.
        let length = unsafe { GetWindowTextW(hwnd, &mut title) } as usize;
        // SAFETY: as above.
        if length > 0 && unsafe { IsWindowVisible(hwnd) }.as_bool() {
            found.push((hwnd.0 as isize, String::from_utf16_lossy(&title[..length])));
        }
        true.into()
    }
    let mut found: Vec<(isize, String)> = Vec::new();
    // SAFETY: the callback only writes into `found`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    found
}

fn page_window() -> Option<isize> {
    top_windows()
        .into_iter()
        .find(|(_, title)| WINDOWS.contains(&title.as_str()))
        .map(|(hwnd, _)| hwnd)
}

/// The text elements of the window (with `any`, every element with a name, its control type
/// after its id), each with its automation id, name and top edge, top first.
fn texts(automation: &IUIAutomation, hwnd: isize, any: bool) -> Vec<(i32, i32, String, String)> {
    // SAFETY: COM calls on a live automation client; every interface is released by Drop.
    unsafe {
        let Ok(root) = automation.ElementFromHandle(HWND(hwnd as *mut _)) else {
            return Vec::new();
        };
        let condition = if any {
            automation.CreateTrueCondition()
        } else {
            automation.CreatePropertyCondition(
                windows::Win32::UI::Accessibility::UIA_ControlTypePropertyId,
                &windows::Win32::System::Variant::VARIANT::from(UIA_TextControlTypeId.0),
            )
        };
        let Ok(condition) = condition else {
            return Vec::new();
        };
        let Ok(all) = root.FindAll(TreeScope_Descendants, &condition) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for at in 0..all.Length().unwrap_or(0) {
            let Ok(element): Result<IUIAutomationElement, _> = all.GetElement(at) else {
                continue;
            };
            let name = element
                .CurrentName()
                .map(|n| n.to_string())
                .unwrap_or_default();
            let mut id = element
                .CurrentAutomationId()
                .map(|n| n.to_string())
                .unwrap_or_default();
            if any {
                if name.is_empty() {
                    continue;
                }
                let kind = element.CurrentControlType().map(|t| t.0).unwrap_or(0);
                id = format!("{id} [{kind}]");
            }
            let rect = element.CurrentBoundingRectangle().unwrap_or_default();
            out.push((rect.top, rect.left, id, name));
        }
        out.sort();
        out
    }
}

fn window_top(hwnd: isize) -> i32 {
    let mut rect = RECT::default();
    // SAFETY: a live handle and a local rectangle.
    let _ = unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut rect) };
    rect.top
}

/// The page's title, as the spike found it (2.8). Settings draws its title as a breadcrumb, a
/// row of text elements with no automation id under the window's "Settings" label ("System",
/// "Display", "Night light"): the title is the row's last. Windows Security's title is its
/// element `TITLE_ID` names.
fn header(automation: &IUIAutomation, hwnd: isize, security: bool) -> Option<String> {
    let found = texts(automation, hwnd, security);
    let top = window_top(hwnd);
    if security {
        // Windows Security's title is an element with no automation id in the band under its
        // label, beside the back button (the spike: "Virus & threat protection" at 57 px).
        return found
            .iter()
            .find(|(y, _, id, name)| {
                (TITLE_BAND.0..=TITLE_BAND.1).contains(&(*y - top))
                    && id.starts_with(" [")
                    && name != "Back"
            })
            .map(|(_, _, _, name)| name.clone());
    }
    let row = found
        .iter()
        .filter(|(y, _, id, name)| *y - top >= 30 && id.is_empty() && !name.is_empty())
        .map(|(y, ..)| *y)
        .min()?;
    found
        .iter()
        .filter(|(y, _, id, _)| *y == row && id.is_empty())
        .max_by_key(|(_, x, ..)| *x)
        .map(|(_, _, _, name)| name.clone())
}

/// What Settings' front page reads in its breadcrumb, from the spike.
const FRONT_PAGE: &str = "Home";

/// Where a Windows Security page's title sits, in pixels below the window's top (the spike).
const TITLE_BAND: (i32, i32) = (45, 70);

fn open(address: &str) {
    // SAFETY: wide strings alive for the call; the shell's default verb on an address.
    unsafe {
        ShellExecuteW(
            None,
            None,
            &HSTRING::from(address),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

fn close_all() {
    for (hwnd, title) in top_windows() {
        if WINDOWS.contains(&title.as_str()) {
            // SAFETY: a close request to a window the probe opened.
            let _ =
                unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
    }
}

#[test]
#[ignore = "opens Settings pages on this screen; needs FLASHRAIL_CONFIRM_HEADERS=yes"]
fn read_the_settings_headers() {
    let spike = std::env::var("FLASHRAIL_HEADER_SPIKE").as_deref() == Ok("1");
    let root = concat!(env!("FLASHRAIL_WORKSPACE_ROOT"), "/target/windows-settings");
    let wanted: Vec<String> = if spike {
        match std::env::var("FLASHRAIL_HEADER_SPIKE_ADDRESSES") {
            Ok(list) => list.split(',').map(str::to_string).collect(),
            Err(_) => SPIKE.iter().map(|s| s.to_string()).collect(),
        }
    } else {
        let text = std::fs::read_to_string(format!("{root}/to-confirm.json"))
            .expect("target/windows-settings/to-confirm.json: run the generator first");
        let list: Vec<serde_json::Value> = serde_json::from_str(&text).expect("to-confirm.json");
        list.iter()
            .filter_map(|one| one["address"].as_str().map(str::to_string))
            .collect()
    };
    println!(
        "opens {} Settings and Windows Security pages on this screen, one at a time, and reads \
         each page's title; do not type meanwhile",
        wanted.len()
    );
    if std::env::var("FLASHRAIL_CONFIRM_HEADERS").as_deref() != Ok("yes") {
        println!("not run: FLASHRAIL_CONFIRM_HEADERS is not yes");
        return;
    }
    // SAFETY: COM up for the test thread, multi-threaded as `uia.rs` uses it.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // SAFETY: an in-process automation client.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation8, None, CLSCTX_ALL) }.expect("UI Automation");
    let _ = automation.cast::<IUIAutomation>();
    let read = std::env::var("FLASHRAIL_HEADERS_READ").unwrap_or_else(|_| "unknown".into());
    let mut out = Vec::new();
    for address in &wanted {
        // Each page in a window of its own, so no reading is the page before's.
        close_all();
        let gone = Instant::now() + Duration::from_secs(5);
        while page_window().is_some() && Instant::now() < gone {
            std::thread::sleep(Duration::from_millis(100));
        }
        let security = address.starts_with("windowsdefender:");
        open(address);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got: Option<String> = None;
        let mut before: Option<String> = None;
        let mut window = None;
        std::thread::sleep(Duration::from_millis(700));
        while Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(300));
            window = page_window();
            if let Some(hwnd) = window {
                if spike {
                    continue;
                }
                // The same title twice in a row: the page has settled.
                let now = header(&automation, hwnd, security);
                if now.is_some() && now == before {
                    got = now;
                    break;
                }
                before = now;
            }
        }
        if spike {
            println!("== {address}: window {window:?}");
            if let Some(hwnd) = window {
                let top = window_top(hwnd);
                for (y, x, id, name) in texts(&automation, hwnd, security).into_iter().take(40) {
                    println!("  y {:4} x {:4} id {id:?} name {name:?}", y - top, x);
                }
            }
            continue;
        }
        let record = match got.or(before) {
            // Settings shows its front page for an address its PC does not have.
            Some(title) if title == FRONT_PAGE => {
                serde_json::json!({"address": address, "notHere": true, "header": title, "read": read})
            }
            Some(title) => serde_json::json!({"address": address, "header": title, "read": read}),
            None => serde_json::json!({"address": address, "header": null, "read": read}),
        };
        println!("{record}");
        out.push(record);
    }
    close_all();
    if !spike {
        std::fs::create_dir_all(root).expect("the folder");
        let mut text = serde_json::to_string_pretty(&out).expect("json");
        text.push('\n');
        std::fs::write(format!("{root}/headers.json"), text).expect("written");
    }
}
