//! `clipboard::monitor`: the history's start, its watcher and keeping a skipped copy, on the platform's clipboard.

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use flashrail_core::bus::Subscription;
use flashrail_core::clipboard::kind::Kind;
use flashrail_core::clipboard::monitor::{ClipboardChanged, ClipboardSkipped, Seen, Skipped};
use flashrail_core::clipboard::store::{Entry, Recording};
use flashrail_core::core::Core;
use flashrail_core::platform::{ClipboardImage, FakeClipboard, FakePlatform, PlatformCall};

use crate::support::core_in;

/// How long a case waits for the watcher to record a copy.
const RECORDED_WITHIN: Duration = Duration::from_secs(10);

/// What looks like a GitHub token to the credential check.
const TOKEN: &str = "ghp_16C7e42F292c6912E7710c838347Ae178B4a";

fn published<E: flashrail_core::bus::Event>(core: &'static Core) -> (Subscription, Receiver<E::Payload>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let subscription = core.bus.subscribe::<E>(move |payload| {
        let _ = tx.lock().unwrap().send(payload.clone());
    });
    (subscription, rx)
}

fn rows(core: &'static Core) -> Vec<Entry> {
    let history = core.clipboard_history.as_ref().expect("the history opened");
    history.store().search("", None, 50).expect("the history reads")
}

fn row(core: &'static Core, text: &str) -> Option<Entry> {
    rows(core).into_iter().find(|entry| entry.text == text)
}

fn watching(platform: &FakePlatform) {
    let deadline = Instant::now() + RECORDED_WITHIN;
    while platform.watching_clipboard() == 0 {
        assert!(Instant::now() < deadline, "the watcher never began waiting for changes");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits for the start's prune and cap, which run on a thread of their own, to finish.
fn tidied(core: &'static Core) {
    let deadline = Instant::now() + RECORDED_WITHIN;
    while core
        .threads
        .live()
        .iter()
        .any(|(name, _)| name == flashrail_core::clipboard::monitor::TIDY)
    {
        assert!(Instant::now() < deadline, "the start's prune never finished");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

fn seed(core: &'static Core, text: &str, at: i64) {
    let history = core.clipboard_history.as_ref().expect("the history opened");
    history
        .store()
        .record(Recording {
            hash: text,
            kind: Kind::Text,
            text,
            html: None,
            app: None,
            app_path: None,
            bytes: text.len() as i64,
            now: at,
        })
        .expect("a row is seeded");
}

/// The start clears what is past the retention and the count the preferences
/// name, and starts the watcher only when recording is on.
#[test]
fn start() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "clipboard": { "retainDays": 7, "maxEntries": 2 } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let core = built.core;

    let now = now();
    seed(core, "copied last month", now - 60 * 60 * 24 * 40);
    for (age, text) in [(3, "one"), (2, "two"), (1, "three")] {
        seed(core, text, now - age);
    }

    assert!(core.start(), "the core starts");
    tidied(core);
    let mut kept: Vec<String> = rows(core).into_iter().map(|entry| entry.text).collect();
    kept.sort();
    assert_eq!(
        kept,
        vec!["three".to_string(), "two".to_string()],
        "past seven days is gone, and only the newest two are kept"
    );
    assert!(
        core.threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-clipboard-watch"),
        "recording is on, so the watcher runs"
    );
    watching(&built.platform);

    let paused = crate::support::data_dir();
    std::fs::write(
        paused.path().join("preferences.json"),
        r#"{ "privacy": { "paused": true } }"#,
    )
    .expect("the preferences are written");
    let private = core_in(paused.path());
    assert!(private.core.start(), "the private core starts");
    tidied(private.core);
    assert!(
        !private
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-clipboard-watch"),
        "private mode records nothing, so no watcher runs"
    );
    assert!(
        !private.platform.calls().contains(&PlatformCall::WatchClipboard),
        "and nothing waits for clipboard changes"
    );
}

/// The start does not wait for the history: with its store held, the core
/// still starts at once and the summon key is still asked for, and the prune
/// runs on its own thread once the store is free.
#[test]
fn start_leaves_the_tidy_to_its_thread() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "clipboard": { "retainDays": 7 } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let core = built.core;
    seed(core, "copied last month", now() - 60 * 60 * 24 * 40);

    let history = core.clipboard_history.as_ref().expect("the history opened");
    let held = history.store();
    let (started, done) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = started.send(core.start());
    });
    // The store is let go only after this answers, so a start that waits on it never answers;
    // the 20 s only turns that hang into a failure.
    assert_eq!(
        done.recv_timeout(Duration::from_secs(20)),
        Ok(true),
        "the start waited for the clipboard history"
    );
    built.shell.run_pending();
    assert_eq!(
        core.hotkeys.registered().first().map(String::as_str),
        Some("Alt+Space"),
        "the summon key was not asked for while the history was busy"
    );
    drop(held);
    tidied(core);
    assert!(row(core, "copied last month").is_none(), "the old row was not pruned");
}

/// Every copy the platform reports is recorded as what it is: text with its
/// formatting, a file list, a picture. A confidential copy and a credential
/// are not, Flashrail's own write is not, and a quit ends the wait.
#[test]
fn watch() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let (core, platform) = (built.core, built.platform.clone());
    let (_changes, changed) = published::<ClipboardChanged>(core);
    let (_skips, skipped) = published::<ClipboardSkipped>(core);

    assert!(core.start(), "the core starts, and with it the watcher");
    watching(&platform);

    platform.copy_into(FakeClipboard {
        text: Some("hello there".into()),
        html: Some(
            "<html><body><!--StartFragment--><b>hello</b> there<!--EndFragment--></body></html>\0"
                .into(),
        ),
        ..FakeClipboard::default()
    });
    changed.recv_timeout(RECORDED_WITHIN).expect("the text was recorded");
    let text = row(core, "hello there").expect("a row for the text");
    assert_eq!(text.kind, Kind::Text);
    assert_eq!(
        core.clipboard_history.as_ref().unwrap().store().html(text.id).expect("readable"),
        Some("<b>hello</b> there".to_string()),
        "the formatting is kept as its fragment"
    );

    platform.copy_into(FakeClipboard {
        files: Some(vec![r"C:\one.txt".into(), r"C:\a folder\two.txt".into()]),
        ..FakeClipboard::default()
    });
    changed.recv_timeout(RECORDED_WITHIN).expect("the file list was recorded");
    let files = row(core, "C:\\one.txt\r\nC:\\a folder\\two.txt").expect("a row for the files");
    assert_eq!(files.kind, Kind::File);

    platform.copy_into(FakeClipboard {
        image: Some(ClipboardImage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        }),
        ..FakeClipboard::default()
    });
    changed.recv_timeout(RECORDED_WITHIN).expect("the picture was recorded");
    let picture = row(core, "Image 2x1").expect("a row for the picture");
    assert_eq!(picture.kind, Kind::Image);
    let png = core
        .clipboard_history
        .as_ref()
        .unwrap()
        .store()
        .blob(picture.id)
        .expect("readable")
        .expect("the picture is stored behind its row");
    assert!(png.starts_with(b"\x89PNG"), "stored as a PNG");

    platform.copy_into(FakeClipboard {
        text: Some("from a password manager".into()),
        confidential: true,
        ..FakeClipboard::default()
    });
    platform.copy_into(FakeClipboard {
        text: Some(TOKEN.into()),
        ..FakeClipboard::default()
    });
    let notice = skipped.recv_timeout(RECORDED_WITHIN).expect("the credential was announced");
    assert_eq!(
        (notice.what.as_str(), notice.length),
        ("GitHub personal access token", TOKEN.len())
    );
    assert!(
        changed.try_recv().is_err(),
        "neither the confidential copy nor the credential was recorded"
    );
    assert_eq!(rows(core).len(), 3);
    let last: Option<Skipped> = core.clipboard_history.as_ref().unwrap().last_skipped();
    assert_eq!(last.map(|s| s.length), Some(TOKEN.len()), "the skip is remembered");

    let history = core.clipboard_history.as_ref().unwrap();
    history
        .own_write(|| core.platform.set_clipboard_text("Flashrail wrote this").map_err(|e| e.0))
        .expect("Flashrail writes the clipboard");
    platform.copy_elsewhere(Some("copied after"));
    changed.recv_timeout(RECORDED_WITHIN).expect("the next copy was recorded");
    assert!(row(core, "copied after").is_some());
    assert!(row(core, "Flashrail wrote this").is_none(), "Flashrail's own write is not the person's copy");

    let report = core.shutdown();
    assert!(report.not_stopped.is_empty(), "the watcher ends with the quit: {report:?}");
    assert_eq!(platform.watching_clipboard(), 0, "and nothing waits for changes any more");
}

/// Keeping the current copy records it whatever it looks like, but never
/// what its owner asked not to be kept.
#[test]
fn keep_current() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    built.platform.copy_into(FakeClipboard {
        text: Some(TOKEN.into()),
        ..FakeClipboard::default()
    });
    let seen = flashrail_core::clipboard::monitor::keep_current(core).expect("the copy is read");
    assert!(
        matches!(seen, Seen::Text { chars, .. } if chars == TOKEN.len()),
        "kept as text: {seen}"
    );
    assert_eq!(row(core, TOKEN).map(|entry| entry.kind), Some(Kind::Text));

    built.platform.copy_into(FakeClipboard {
        text: Some("from a password manager".into()),
        confidential: true,
        ..FakeClipboard::default()
    });
    let seen = flashrail_core::clipboard::monitor::keep_current(core).expect("the copy is looked at");
    assert!(matches!(seen, Seen::Confidential), "{seen}");
    assert!(row(core, "from a password manager").is_none(), "its owner asked for it not to be kept");
}
