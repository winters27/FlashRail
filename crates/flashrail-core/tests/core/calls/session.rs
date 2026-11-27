//! `session`: a window of the brain's, by its handle, asks for the hooks to be checked when
//! the machine comes back.

use crate::support::{core_in, OwnWindow};

const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMSUSPEND: usize = 0x0004;
const PBT_APMRESUMESUSPEND: usize = 0x0007;

/// A suspend is passed on and checks nothing; a resume is passed on and checks both
/// hooks of this core, the snippet hook having counted no keys.
#[test]
fn watch() {
    let temp = crate::support::data_dir();
    // Nothing that wants a keyboard hook, so the check that waking asks for
    // finds both idle and installs nothing on this machine.
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{
            "hotkey": { "open": [], "switcher": "", "capture": "", "captureScreen": "" },
            "snippets": { "expandKeywords": false },
            "taps": { "modifier": null },
            "hyper": { "key": null }
        }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    assert!(!built.core.expander.wanted(), "nothing here wants the snippet hook");
    assert!(!built.core.dictation.settings().enabled, "nor the dictation one");
    let window = OwnWindow::open(200, 100);

    assert!(flashrail_core::session::watch(built.core, window.hwnd));

    window.send(WM_POWERBROADCAST, PBT_APMSUSPEND, 0);
    assert_eq!(built.core.hook_watch.last_seen(), (None, None), "going to sleep checks nothing");

    window.send(WM_POWERBROADCAST, PBT_APMRESUMESUSPEND, 0);
    let (snippets, dictation) = built.core.hook_watch.last_seen();
    assert_eq!(snippets, Some(0), "the snippet hook was checked on waking");
    assert!(dictation.is_some(), "the dictation hook was checked on waking");

    assert_eq!(
        window.reached(),
        vec![
            (WM_POWERBROADCAST, PBT_APMSUSPEND, 0),
            (WM_POWERBROADCAST, PBT_APMRESUMESUSPEND, 0),
        ],
        "both reached the window's own procedure"
    );

    assert!(!flashrail_core::session::watch(built.core, 0), "no window, nothing watched");
}

const WM_WTSSESSION_CHANGE: u32 = 0x02B1;

/// An unlock and a reconnect, at the console or from a remote client, each check the hooks, so a
/// hook Windows took away is put back and the Windows-key watcher starts again idle on its new
/// thread; a lock checks nothing (m4: no hook of this desktop runs on the lock screen).
#[test]
fn unlock_and_reconnect_are_heard() {
    for (event, name, checks) in [
        (0x8, "WTS_SESSION_UNLOCK", true),
        (0x3, "WTS_REMOTE_CONNECT", true),
        (0x1, "WTS_CONSOLE_CONNECT", true),
        (0x7, "WTS_SESSION_LOCK", false),
    ] {
        let temp = crate::support::data_dir();
        std::fs::write(temp.path().join("preferences.json"), crate::support::QUIET_PREFS_JSON)
            .expect("the preferences are written");
        let built = core_in(temp.path());
        assert!(!built.core.expander.wanted(), "a hook went in for this case");
        let window = OwnWindow::open(200, 100);
        assert!(flashrail_core::session::watch(built.core, window.hwnd));

        window.send(WM_WTSSESSION_CHANGE, event, 1);
        let (snippets, _) = built.core.hook_watch.last_seen();
        assert_eq!(snippets.is_some(), checks, "{name}");
    }
}

/// E5b: the tip shows on a summon not made with the Windows key while the tap opens Flashrail,
/// and stops after three Windows-key opens or twenty summons, its counts in the data folder; with
/// the tap off it neither shows nor counts.
#[test]
fn the_windows_key_tip_stops_after_three_uses_or_twenty_summons() {
    use flashrail_core::hotkeys::Heard;
    use flashrail_core::windows_key_tip::Counts;

    let on = |open: &str| {
        let temp = crate::support::data_dir();
        let mut file: serde_json::Value =
            serde_json::from_str(crate::support::QUIET_PREFS_JSON).expect("the quiet preferences");
        file["hotkey"]["open"] = serde_json::from_str(open).expect("the bindings");
        std::fs::write(temp.path().join("preferences.json"), file.to_string()).expect("written");
        let built = core_in(temp.path());
        (temp, built)
    };
    let summon = |built: &crate::support::Built, heard: Heard| {
        flashrail_core::windows_key_tip::heard(built.core, heard);
        flashrail_core::summon::show(built.core);
        built.core.tip.showing()
    };
    let on_disk = |temp: &crate::support::DataDir| -> Counts {
        let file = flashrail_core::windows_key_tip::path(temp.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if let Ok(text) = std::fs::read_to_string(&file) {
                if let Ok(counts) = serde_json::from_str::<serde_json::Value>(&text)
                    .map(|value| value.get("items").cloned().unwrap_or(value))
                    .and_then(serde_json::from_value::<Counts>)
                {
                    return counts;
                }
            }
            assert!(std::time::Instant::now() < deadline, "the counts were never written");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    };

    let (temp, built) = on(r#"["Win", "Alt+Space"]"#);
    assert!(summon(&built, Heard::ByTheHook), "an Alt+Space summon showed no tip");
    for open in 1..=3 {
        assert!(!summon(&built, Heard::ByWindowsKey), "the tip showed on Windows-key open {open}");
    }
    assert!(!summon(&built, Heard::ByTheHook), "the tip showed after three Windows-key opens");
    assert!(built.core.tip.counts().retired());
    // Written as the launcher is put away, with the icons.
    flashrail_core::summon::went_away(built.core);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while on_disk(&temp) != built.core.tip.counts() {
        assert!(std::time::Instant::now() < deadline, "the last counts were never written");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(on_disk(&temp), Counts { summons: 4, tap_opens: 3 });

    let (_twenty, built) = on(r#"["Win"]"#);
    for at in 1..=20 {
        assert!(summon(&built, Heard::ByRegistration), "summon {at} showed no tip");
    }
    assert!(!summon(&built, Heard::ByRegistration), "the tip showed on summon 21");

    let (off_temp, built) = on(r#"["Alt+Space"]"#);
    assert!(!summon(&built, Heard::ByTheHook), "the tip showed with the Windows key off");
    assert_eq!(built.core.tip.counts(), Counts::default());
    flashrail_core::summon::went_away(built.core);
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        !flashrail_core::windows_key_tip::path(off_temp.path()).exists(),
        "counts were written with the Windows key off"
    );
}

/// Explorer starting again broadcasts `TaskbarCreated`, the message registered by that name: the
/// tray's mark is asked to follow the taskbar's size again, once, and no other message does.
#[test]
fn taskbar_created_asks_the_tray_to_follow_the_taskbar() {
    use flashrail_core::platform::PlatformCall;
    let follows = |built: &crate::support::Built| {
        built
            .platform
            .calls()
            .iter()
            .filter(|call| matches!(call, PlatformCall::FollowTaskbar))
            .count()
    };
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let window = OwnWindow::open(200, 100);
    assert!(flashrail_core::session::watch(built.core, window.hwnd));
    window.send(WM_POWERBROADCAST, PBT_APMSUSPEND, 0);
    assert_eq!(follows(&built), 0, "a message that is not the taskbar's asked the tray");
    // SAFETY: a NUL-terminated name that outlives the call.
    let message = unsafe {
        windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!(
            "TaskbarCreated"
        ))
    };
    assert!(message != 0);
    window.send(message, 0, 0);
    assert_eq!(follows(&built), 1, "Explorer starting again did not ask the tray to follow the taskbar");
}

const WM_SETTINGCHANGE: u32 = 0x001A;

/// A settings broadcast publishes the system settings only when they read differently
/// from the last reading, which watching took.
#[test]
fn a_settings_broadcast_publishes_only_a_change() {
    use flashrail_core::session::{SystemSettingChanged, SystemSettings};
    use std::sync::{Arc, Mutex};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let heard: Arc<Mutex<Vec<SystemSettings>>> = Arc::default();
    let _listening = built.core.bus.subscribe::<SystemSettingChanged>({
        let heard = heard.clone();
        move |settings| heard.lock().unwrap().push(*settings)
    });
    let window = OwnWindow::open(200, 100);
    assert!(flashrail_core::session::watch(built.core, window.hwnd));
    let now = flashrail_core::session::read();
    assert_eq!(built.core.system_settings.current(), Some(now), "watching reads them");

    window.send(WM_SETTINGCHANGE, 0, 0);
    assert!(heard.lock().unwrap().is_empty(), "a broadcast that changed nothing was published");

    // As if the last reading had been taken with less motion asked for the other way.
    let other = SystemSettings {
        reduce_motion: !now.reduce_motion,
        ..now
    };
    built.core.system_settings.changed(other);
    window.send(WM_SETTINGCHANGE, 0, 0);
    window.send(WM_SETTINGCHANGE, 0, 0);
    assert_eq!(*heard.lock().unwrap(), [now], "the change was published once, as it reads now");
}

/// A settings broadcast whose area is "Environment" (the Path changed) asks the start to look
/// again, once each; any other area, or none, does not, and a longer word that begins the same
/// way is not the area either.
#[test]
fn an_environment_broadcast_asks_for_the_index_to_be_read_again() {
    use flashrail_core::startup::StartupCall;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let asked = |built: &crate::support::Built| {
        built
            .startup
            .calls()
            .iter()
            .filter(|call| matches!(call, StartupCall::EnvironmentChanged))
            .count()
    };
    let window = OwnWindow::open(200, 100);
    assert!(flashrail_core::session::watch(built.core, window.hwnd));

    let text = |said: &str| -> Vec<u16> { said.encode_utf16().chain([0]).collect() };
    for said in ["intl", "Policy", "Environments", "Environ", ""] {
        let wide = text(said);
        window.send(WM_SETTINGCHANGE, 0, wide.as_ptr() as isize);
    }
    window.send(WM_SETTINGCHANGE, 0, 0);
    assert_eq!(asked(&built), 0, "an area that is not the environment asked");

    let wide = text("Environment");
    window.send(WM_SETTINGCHANGE, 0, wide.as_ptr() as isize);
    assert_eq!(asked(&built), 1);
    let lower = text("environment");
    window.send(WM_SETTINGCHANGE, 0, lower.as_ptr() as isize);
    assert_eq!(asked(&built), 2, "the area's case is not part of its name");
}
