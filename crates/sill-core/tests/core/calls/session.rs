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
            "hotkey": { "summon": "", "switcher": "", "capture": "", "captureScreen": "" },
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

    assert!(sill_core::session::watch(built.core, window.hwnd));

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

    assert!(!sill_core::session::watch(built.core, 0), "no window, nothing watched");
}
