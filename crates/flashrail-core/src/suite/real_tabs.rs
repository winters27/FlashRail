//! Against the browsers actually running on this machine.
//!
//! The fixtures in `uia.rs` decide which tab a row means once the strip has
//! been read. They cannot say whether a real Chromium or a real Firefox
//! exposes a strip at all, how deep it sits, what a tab is called there, or
//! what any of it costs, and all four of those are decided by somebody else's
//! release notes rather than by this codebase.
//!
//! Ignored, because a build agent has no browser open:
//!
//! ```text
//! cargo test --lib real_tabs -- --ignored --nocapture
//! ```

#[cfg(windows)]
use crate::browsers::Family;

/// Which families this run is allowed to touch.
///
/// An environment variable rather than a constant, and the only one of these
/// probes that takes an argument, because reading a Firefox window is not
/// only a read: it switches that browser's accessibility engine on. A probe
/// that cannot be pointed at one family cannot measure what the other one
/// costs, because the first run is the only cold one there will be until
/// somebody restarts their browser.
///
/// ```text
/// FLASHRAIL_TABS=chromium cargo test --lib real_tabs -- --ignored --nocapture
/// ```
#[cfg(windows)]
fn wanted() -> Vec<Family> {
    match std::env::var("FLASHRAIL_TABS").unwrap_or_default().as_str() {
        "chromium" => vec![Family::Chromium],
        "firefox" => vec![Family::Firefox],
        _ => vec![Family::Chromium, Family::Firefox],
    }
}

/// One window rather than all of them, when `FLASHRAIL_TABS_WINDOW` names one.
///
/// A handle in hexadecimal. It exists so a probe that switches tabs can be
/// pointed at a window the person running it opened, rather than at the one
/// they are reading.
#[cfg(windows)]
fn only_this_window(open: &mut Vec<crate::uia::Open>) {
    let Ok(only) = std::env::var("FLASHRAIL_TABS_WINDOW") else {
        return;
    };

    let only = isize::from_str_radix(only.trim_start_matches("0x"), 16).expect("a window handle");
    open.retain(|one| one.window == only);
}

/// Prints the tree under every browser window, shallowly.
///
/// The one thing about this feature that cannot be reasoned about from inside
/// the codebase: where in somebody else's window the tab strip is, and what
/// the elements in it are called.
#[test]
#[ignore]
#[cfg(windows)]
fn the_shape_of_a_real_browser_window() {
    let windows = crate::windowing::list();
    let mut open = crate::uia::browser_windows(&windows, &wanted());
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no browser is running here. every window seen:");
        for window in &windows {
            println!("  {:<40} {}", window.app_path, window.title);
        }
        return;
    }

    for one in &open {
        println!("\n=== {} window {:#x} ===", one.browser, one.window);
        print!("{}", crate::uia::dump(one.window, 12));
    }
}

/// Reads the open tabs, and says what it cost.
#[test]
#[ignore]
#[cfg(windows)]
fn the_tabs_open_here_read() {
    let listing = std::time::Instant::now();
    let windows = crate::windowing::list();
    let listed = listing.elapsed();

    let mut open = crate::uia::browser_windows(&windows, &wanted());
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no browser is running here");
        return;
    }

    println!(
        "browser windows: {:?}",
        open.iter()
            .map(|one| (&one.browser, format!("{:#x}", one.window)))
            .collect::<Vec<_>>()
    );

    let reading = std::time::Instant::now();
    let tabs = crate::uia::read(&open);
    let read = reading.elapsed();

    for tab in &tabs {
        println!(
            "  {:>3} {:<7} {}{}",
            tab.index,
            tab.browser,
            if tab.active { "* " } else { "  " },
            tab.title
        );
    }

    println!(
        "\n{} windows, {} tabs. window list {:?}, tab read {:?}",
        open.len(),
        tabs.len(),
        listed,
        read
    );

    // The claim: a running browser yields tabs. Not asserted for a machine
    // with none open, which is the line above.
    assert!(
        !tabs.is_empty(),
        "{} browser windows are open and not one tab came back, which is what \
         happens when the strip is deeper than the walk goes or a browser \
         renamed its control types",
        open.len()
    );
}

/// A second read after the first, which is what a second keystroke costs.
///
/// Separated from the first because the two numbers are different and the
/// difference is the point: the first read pays for whatever the browser has
/// to switch on, and every read after it does not.
#[test]
#[ignore]
#[cfg(windows)]
fn a_second_read_is_cheaper_than_the_first() {
    let windows = crate::windowing::list();
    let mut open = crate::uia::browser_windows(&windows, &wanted());
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no browser is running here");
        return;
    }

    for round in 0..5 {
        let at = std::time::Instant::now();
        let tabs = crate::uia::read(&open);
        println!("read {round}: {} tabs in {:?}", tabs.len(), at.elapsed());
    }

    println!("\nwhere a read spends itself:\n{}", crate::uia::cost(&open));
}

/// Switches to every tab of a window in turn, and checks it worked.
///
/// The one claim in this feature that a fixture cannot make: that the row does
/// what it says. Reading a strip and choosing a row out of it are testable
/// over values; **whether the tab somebody pressed Enter on is the tab that
/// comes to the front** is a question about two other programs.
///
/// Every tab, not one, because activating the tab that is already in front
/// proves nothing and is the case a broken implementation passes.
///
/// It puts the tab that was in front back before it finishes, so it can be run
/// against a browser somebody is using. `FLASHRAIL_TABS_WINDOW`, a window handle in
/// hexadecimal, narrows it to one window if that is not good enough.
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=0xf70ae8 cargo test --lib real_tabs::switching -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn switching_to_a_tab_brings_that_tab_to_the_front() {
    let windows = crate::windowing::list();
    let mut open = crate::uia::browser_windows(&windows, &wanted());
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no browser is running here");
        return;
    }

    for one in &open {
        let tabs = crate::uia::read(std::slice::from_ref(one));

        let Some(was) = tabs.iter().find(|tab| tab.active).or(tabs.first()).cloned() else {
            println!("{} window {:#x} has no tabs", one.browser, one.window);
            continue;
        };

        for tab in &tabs {
            let at = std::time::Instant::now();
            let switched = crate::uia::activate(&tab.located());
            let took = at.elapsed();

            assert!(
                switched.is_ok(),
                "{} would not switch to {:?}: {switched:?}",
                one.browser,
                tab.title
            );

            let now = crate::uia::read(std::slice::from_ref(one));
            let front = now.iter().find(|other| other.active);

            assert_eq!(
                front.map(|other| other.key.as_str()),
                Some(tab.key.as_str()),
                "{} switched to {:?} and {:?} is the tab in front",
                one.browser,
                tab.title,
                front.map(|other| &other.title)
            );

            println!(
                "{} {:?} came to the front in {took:?}",
                one.browser, tab.title
            );
        }

        /*
         * The same again, with the recorded position deliberately wrong.
         *
         * Without this the probe proves less than it looks like it does. Every
         * row above was activated against a strip that had not moved since it
         * was read, so an implementation that ignored the browser's own
         * identifier and simply went to the position it remembered would pass
         * every one of them. It was sabotaged exactly that way and it did.
         *
         * A person's tabs move between the keystroke and the Enter. This is
         * that, made to happen: each tab is asked for at somebody else's
         * position, and the identifier is all that is left to go on.
         */
        for tab in &tabs {
            let mut misremembered = tab.located();
            misremembered.index = (tab.index + 1) % tabs.len().max(1);

            crate::uia::activate(&misremembered).unwrap_or_else(|err| {
                panic!("{} would not switch to {:?}: {err}", one.browser, tab.title)
            });

            let now = crate::uia::read(std::slice::from_ref(one));
            let front = now.iter().find(|other| other.active);

            assert_eq!(
                front.map(|other| other.key.as_str()),
                Some(tab.key.as_str()),
                "{} was asked for {:?} at the wrong position and brought {:?} \
                 to the front, so the position is deciding and not the \
                 browser's own name for the tab",
                one.browser,
                tab.title,
                front.map(|other| &other.title)
            );
        }

        println!(
            "{} switched to all {} of them again from the wrong position",
            one.browser,
            tabs.len()
        );

        // Back where it was, so this can be run against a browser in use.
        let _ = crate::uia::activate(&was.located());
    }
}

/// The whole path a keystroke takes, against a real browser.
///
/// The probes above prove each half. This is the join: read the strip, rank it
/// against what somebody typed, build the row the window would draw, and then
/// take that row's entrypoint back apart and switch to it, which is what
/// pressing Enter on it does.
///
/// It exists because the entrypoint is the one place where a value leaves Rust
/// and comes back. Everything either side of that is checked by fixtures; the
/// crossing itself is only ever checked here and in the fixture that pairs the
/// writer with the reader.
///
/// > [!WARNING]
/// > **"The tab in front" is a question with one answer per window.** This
/// > read every open browser window into one list and then asked which tab in
/// > that list was active, which is the first window's answer whatever window
/// > was just switched in. With one browser open it passes; with two it fails
/// > against a working implementation, which is what happened when this was
/// > run against two Edge windows. Every read-back below names the window the
/// > tab belongs to.
#[test]
#[ignore]
#[cfg(windows)]
fn a_row_built_the_way_the_window_builds_one_still_switches() {
    let windows = crate::windowing::list();
    let mut open = crate::uia::browser_windows(&windows, &wanted());
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no browser is running here");
        return;
    }

    let tabs = crate::uia::read(&open);

    // One per window, because each window has a tab in front of its own and
    // putting "the" one back would leave every other window switched.
    let was: Vec<crate::uia::Tab> = open
        .iter()
        .filter_map(|one| {
            tabs.iter()
                .find(|tab| tab.window == one.window && tab.active)
                .cloned()
        })
        .collect();

    if was.is_empty() {
        println!("nothing is in front, so there is nothing to put back");
        return;
    }

    // The query every tab matches, so the ranking is exercised without this
    // probe needing to know what anybody has open.
    let ranked = crate::uia::rank(tabs, "", 20);
    assert!(
        !ranked.is_empty(),
        "the read found tabs and ranking lost them"
    );

    for tab in ranked {
        let title = tab.title.clone();
        let key = tab.key.clone();
        let window = tab.window;
        let row = crate::commands::search::TabRow::from(tab);

        let want = crate::uia::Where::parse(row.entrypoint())
            .unwrap_or_else(|| panic!("the row for {title:?} does not parse back"));

        crate::uia::activate(&want)
            .unwrap_or_else(|err| panic!("the row for {title:?} would not switch: {err}"));

        // This tab's own window and no other. See the warning above.
        let mine: Vec<crate::uia::Open> = open
            .iter()
            .filter(|one| one.window == window)
            .cloned()
            .collect();

        let now = crate::uia::read(&mine);
        let front = now.iter().find(|other| other.active);

        assert_eq!(
            front.map(|other| other.key.as_str()),
            Some(key.as_str()),
            "the row for {title:?} brought {:?} to the front of window {window:#x}",
            front.map(|other| &other.title)
        );

        println!("the row for {title:?} switched to it");
    }

    for tab in &was {
        let _ = crate::uia::activate(&tab.located());
    }
}

/// What reading a Firefox window costs inside Firefox.
///
/// Firefox keeps its accessibility engine off until a client asks for it, and
/// `ElementFromHandle` is the asking. This prints the working set of every
/// process of that browser before the read, straight after it, and a few
/// seconds later, which is the only honest way to say what the feature costs
/// somebody whose daily browser is a Firefox.
///
/// Run it against a browser that has not been read yet in its current run, or
/// the before and after are the same number for the boring reason.
///
/// **`FLASHRAIL_TABS=chromium` stops it**, and it has to. This is the one probe here
/// that names a family rather than reading [`wanted`], which is right for a
/// test about Firefox and wrong the moment somebody runs the whole file:
/// `cargo test --lib real_tabs` with the variable set to `chromium` reached a
/// Firefox anyway, which is exactly the thing the variable exists to prevent.
#[test]
#[ignore]
#[cfg(windows)]
fn what_reading_a_firefox_costs_that_firefox() {
    if wanted() == [Family::Chromium] {
        println!("FLASHRAIL_TABS says Chromium only, and reading a Firefox is not free");
        return;
    }

    let windows = crate::windowing::list();
    let mut open = crate::uia::browser_windows(&windows, &[Family::Firefox]);
    only_this_window(&mut open);

    if open.is_empty() {
        println!("no Firefox-family browser is running here");
        return;
    }

    // The process that draws the window, which is where a Firefox keeps its
    // accessibility engine. Reported beside the whole browser, because the
    // whole browser's number wanders by tens of megabytes on its own and would
    // hide anything this feature does.
    let pid = windows
        .iter()
        .find(|window| window.id == open[0].window)
        .map(|window| window.pid)
        .unwrap_or_default();

    let exe = open[0]
        .program
        .clone()
        .unwrap_or_default()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or_default()
        .to_string();

    println!("before: {}", working_set(&exe, pid));

    let at = std::time::Instant::now();
    let tabs = crate::uia::read(&open);
    println!("read {} tabs in {:?}", tabs.len(), at.elapsed());

    println!("after:  {}", working_set(&exe, pid));
    std::thread::sleep(std::time::Duration::from_secs(10));
    println!("+10s:   {}", working_set(&exe, pid));

    let at = std::time::Instant::now();
    let tabs = crate::uia::read(&open);
    println!("second read {} tabs in {:?}", tabs.len(), at.elapsed());
    println!("+read:  {}", working_set(&exe, pid));
}

/// What one process and one whole browser weigh right now.
///
/// Through PowerShell rather than through a process walk of our own, for the
/// same reason the Apps folder is enumerated that way: this is a diagnostic
/// print, and a diagnostic is not worth a second implementation of process
/// enumeration in this codebase.
#[cfg(windows)]
fn working_set(exe: &str, pid: u32) -> String {
    let name = exe.trim_end_matches(".exe");

    let mut ask = crate::helper::Spec::new("powershell");
    ask.stdout(crate::helper::Io::Piped).args([
            "-NoProfile",
            "-Command",
            &format!(
                "$all = Get-Process -Name '{name}' -ErrorAction SilentlyContinue; \
                 $one = Get-Process -Id {pid} -ErrorAction SilentlyContinue; \
                 'window process {{0:N1}} MB, whole browser {{1}} processes {{2:N0}} MB' -f \
                 ($one.WorkingSet64 / 1MB), @($all).Count, \
                 (($all | Measure-Object WorkingSet64 -Sum).Sum / 1MB)"
            ),
        ]);
    let Ok(out) = crate::helper::spawn_helper(None, None, &ask)
        .map_err(std::io::Error::from)
        .and_then(|helper| helper.wait_with_output(std::time::Duration::from_secs(30)))
    else {
        return "could not ask".to_string();
    };

    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// What a browser page search really costs on this machine.
///
/// Written because Brandon reported the launcher sticking for seconds while
/// typing, and turning browsers off fixed it. Measured here: the copy is 9 ms
/// and the query 7 ms against the file directly, profiles list in ~24 ms, and
/// the whole search is 65 to 101 ms with three profiles and a 31 MB history.
///
/// So **no part of this path is slow on its own**, which is the useful thing
/// it says. Whatever costs the seconds is interaction rather than any one of
/// these, and a future session should start from that rather than re-timing
/// the copy.
#[test]
#[ignore]
#[cfg(windows)]
fn what_a_page_search_costs_here() {
    let scratch = std::env::temp_dir().join("flashrail-pages-probe");
    let _ = std::fs::create_dir_all(&scratch);

    let want = crate::browsers::Want {
        history: true,
        bookmarks: true,
    };

    let copies = crate::browsers::Copies::default();
    for round in 0..3 {
        let at = std::time::Instant::now();
        let found = crate::browsers::profiles();
        let listing = at.elapsed();

        let at = std::time::Instant::now();
        let hits = crate::browsers::search("game", 6, want, &scratch, &copies).hits;
        println!(
            "round {round}: {} profiles listed in {listing:?}, {} hits in {:?}",
            found.len(),
            hits.len(),
            at.elapsed()
        );
    }

    let _ = std::fs::remove_dir_all(&scratch);
}

/// **Close Tab presses a real tab's own close button** (D217 b): in a scratch Edge
/// (`msedge.exe --user-data-dir=<scratch>`), never the person's, the tab whose title begins with
/// `FLASHRAIL_CLOSE_TITLE` is closed through its close button, and read again it is gone while
/// the window's other tabs stay.
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=<the scratch window, hex> FLASHRAIL_CLOSE_TITLE=<its title's start> \
/// cargo test --lib real_tabs::closing_a_real_tab -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn closing_a_real_tab_presses_its_close_button() {
    let window = std::env::var("FLASHRAIL_TABS_WINDOW").expect("the scratch window");
    let window = isize::from_str_radix(window.trim_start_matches("0x"), 16).expect("a handle");
    let title = std::env::var("FLASHRAIL_CLOSE_TITLE").expect("the tab's title");
    let open = crate::uia::Open {
        window,
        browser: "Edge".to_string(),
        family: Family::Chromium,
        program: None,
    };
    let before = crate::uia::read_window(&open);
    let doomed = before
        .iter()
        .find(|tab| tab.title.starts_with(&title))
        .expect("the tab to close");
    println!("closing {:?} of {} tabs", doomed.title, before.len());
    assert_eq!(
        crate::uia::close_until(
            &doomed.located(),
            &crate::uia::Deadline::after(std::time::Duration::from_secs(3)),
            &crate::uia::Asking::default(),
        ),
        Ok(crate::uia::Closed::Done)
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut after = crate::uia::read_window(&open);
    while after.len() >= before.len() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(100));
        after = crate::uia::read_window(&open);
    }
    assert_eq!(after.len(), before.len() - 1, "{after:#?}");
    assert!(!after.iter().any(|tab| tab.title == doomed.title));
}

/// **A Gecko tab is closed by the keyboard** (D236 a): its tabs carry no close button UI
/// Automation reaches, so the tab is selected, its window brought to the front, and Ctrl+W sent
/// to that window: one tab fewer, the one named gone, and the window in front. Takes the
/// keyboard for a moment. Run against a scratch Zen (`zen.exe -no-remote -profile <scratch>`)
/// holding at least two tabs, never the person's:
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=<the scratch window, hex> FLASHRAIL_CLOSE_TITLE=<a tab's title> \
/// cargo test --lib real_tabs::closing_a_gecko_tab -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn closing_a_gecko_tab_sends_ctrl_w_to_its_window() {
    let window = std::env::var("FLASHRAIL_TABS_WINDOW").expect("the scratch window");
    let window = isize::from_str_radix(window.trim_start_matches("0x"), 16).expect("a handle");
    let title = std::env::var("FLASHRAIL_CLOSE_TITLE").expect("the tab's title");
    let open = crate::uia::Open {
        window,
        browser: "Zen".to_string(),
        family: Family::Firefox,
        program: None,
    };
    let before = crate::uia::read_window(&open);
    let doomed = before
        .iter()
        // A Gecko tab not loaded yet is named by its address, which holds the page's name.
        .find(|tab| tab.title.contains(&title))
        .expect("the tab to close");
    println!(
        "closing {:?} of {} tabs by the keyboard",
        doomed.title,
        before.len()
    );
    // Read back from the strip, not taken on the keys alone (CB2B M7).
    assert_eq!(
        crate::uia::close_until(
            &doomed.located(),
            &crate::uia::Deadline::after(std::time::Duration::from_secs(3)),
            &crate::uia::Asking::default(),
        ),
        Ok(crate::uia::Closed::Done)
    );
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut after = crate::uia::read_window(&open);
    while after.len() >= before.len() && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(100));
        after = crate::uia::read_window(&open);
    }
    assert_eq!(after.len(), before.len() - 1, "{after:#?}");
    assert!(!after.iter().any(|tab| tab.title == doomed.title));
    // SAFETY: takes nothing and returns a handle or null.
    let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    assert_eq!(
        front.0 as isize, window,
        "the browser's window is not in front"
    );
}

/// **A pinned Gecko tab is said to stay open** (CB2B M7): Ctrl+W does not close a pinned tab
/// (Firefox moves to the next tab), so Close Tab on one answers that it stayed, and the tab is
/// still in the strip. Asked within Close Tab's own wait (`SWITCH_WAIT`), and timed from the
/// call, so on a long strip it measures the whole chain: the first reading, the selection, the
/// window brought forward, the keys, the bound and the reading after it (CB4 m4). Takes the
/// keyboard for a moment. Run against a scratch Zen (`zen.exe -no-remote -profile <scratch>`)
/// whose tab `FLASHRAIL_PINNED_TITLE` is pinned:
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=<the scratch window, hex> FLASHRAIL_PINNED_TITLE=<its title> \
/// cargo test --lib real_tabs::a_pinned_gecko_tab -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn a_pinned_gecko_tab_is_said_to_stay_open() {
    let window = std::env::var("FLASHRAIL_TABS_WINDOW").expect("the scratch window");
    let window = isize::from_str_radix(window.trim_start_matches("0x"), 16).expect("a handle");
    let title = std::env::var("FLASHRAIL_PINNED_TITLE").expect("the pinned tab's title");
    let open = crate::uia::Open {
        window,
        browser: "Zen".to_string(),
        family: Family::Firefox,
        program: None,
    };
    let before = crate::uia::read_window(&open);
    let pinned = before
        .iter()
        .find(|tab| tab.title.contains(&title))
        .expect("the pinned tab");
    let called = std::time::Instant::now();
    let answer = crate::uia::close_until(
        &pinned.located(),
        &crate::uia::Deadline::after(crate::uia::SWITCH_WAIT),
        &crate::uia::Asking::default(),
    );
    println!(
        "a pinned tab of {} tabs, closed by the keyboard: {answer:?} in {} ms",
        before.len(),
        called.elapsed().as_millis()
    );
    assert_eq!(answer, Ok(crate::uia::Closed::Kept));
    let after = crate::uia::read_window(&open);
    // By its identifier: a tab named by its address is renamed once its page loads.
    assert!(
        after
            .iter()
            .any(|tab| tab.located().key == pinned.located().key),
        "{after:#?}"
    );
}

/// **How long a closed tab stays in its strip** (CB3 M9, CB3B M4): each tab whose title begins
/// with one of `FLASHRAIL_MEASURE_TITLES` (separated by `|`, in order) is closed, and the strip is
/// then read as Close Tab reads it until the tab is gone or 10 s pass; the time is printed with
/// each read's own. On a Gecko window (the default) the tab is selected, its window brought to the
/// front and Ctrl+W sent, timed from the keys; with `FLASHRAIL_TABS=chromium` its close button is
/// pressed through Invoke by Close Tab itself (`close_until`), timed from the call, so the time
/// also holds the strip's first reading and the search for the button: a bound from above.
/// Measures what [`crate::uia::KEPT_AFTER`] must outlast. Takes the keyboard for a moment. Run
/// against a scratch Zen (`zen.exe -no-remote -profile <scratch>`) or a scratch Edge
/// (`msedge.exe --user-data-dir=<scratch>`) only:
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=<the scratch window, hex> FLASHRAIL_MEASURE_TITLES=close-1|pin-me \
/// cargo test --lib real_tabs::how_long_a_closed -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn how_long_a_closed_tab_stays_in_its_strip() {
    use std::time::{Duration, Instant};
    let window = std::env::var("FLASHRAIL_TABS_WINDOW").expect("the scratch window");
    let window = isize::from_str_radix(window.trim_start_matches("0x"), 16).expect("a handle");
    let titles = std::env::var("FLASHRAIL_MEASURE_TITLES").expect("the tabs to close");
    let chromium = wanted() == [Family::Chromium];
    let open = crate::uia::Open {
        window,
        browser: if chromium { "Edge" } else { "Zen" }.to_string(),
        family: if chromium {
            Family::Chromium
        } else {
            Family::Firefox
        },
        program: None,
    };
    for title in titles.split('|') {
        let read = Instant::now();
        let before = crate::uia::read_window(&open);
        println!(
            "measure {title}: {} tabs read in {} ms",
            before.len(),
            read.elapsed().as_millis()
        );
        // A tab not loaded yet is named by its address, which holds its page's name.
        let Some(tab) = before.iter().find(|tab| tab.title.contains(title)) else {
            println!("measure {title}: not in the strip");
            continue;
        };
        let want = tab.located();
        let sent = if chromium {
            let called = Instant::now();
            let answer = crate::uia::close_until(
                &want,
                &crate::uia::Deadline::after(Duration::from_secs(10)),
                &crate::uia::Asking::default(),
            );
            println!(
                "measure {title}: Close Tab answered {answer:?} in {} ms",
                called.elapsed().as_millis()
            );
            called
        } else {
            crate::uia::activate_until(
                &want,
                &crate::uia::Deadline::after(Duration::from_secs(3)),
            )
            .expect("selected");
            crate::windowing::focus(window).expect("brought forward");
            let front = Instant::now() + Duration::from_millis(1500);
            // SAFETY: takes nothing and returns a handle or null.
            while unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() }.0
                as isize
                != window
            {
                assert!(
                    Instant::now() < front,
                    "the scratch window did not come to the front"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            std::thread::sleep(Duration::from_millis(150));
            let sent = Instant::now();
            assert!(
                crate::input::ctrl_to(window, crate::input::VK_W),
                "the keys were not sent"
            );
            sent
        };
        let mut slowest_read = Duration::ZERO;
        let mut reads = 0;
        let gone = loop {
            let read = Instant::now();
            let strip = crate::uia::read_window(&open);
            slowest_read = slowest_read.max(read.elapsed());
            reads += 1;
            if !strip.iter().any(|now| now.located().key == want.key) {
                break Some(sent.elapsed());
            }
            if sent.elapsed() > Duration::from_secs(10) {
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        match gone {
            Some(after) => println!(
                "measure {title}: gone from the strip {} ms after the asking ({reads} reads, the slowest {} ms)",
                after.as_millis(),
                slowest_read.as_millis()
            ),
            None => println!(
                "measure {title}: still in the strip 10 s after the asking ({reads} reads, the slowest {} ms)",
                slowest_read.as_millis()
            ),
        }
        std::thread::sleep(Duration::from_millis(800));
    }
}

/// **A Gecko window's tab in front, newer than its session file, shows its address** (D230 b,
/// D231 c, L1PASSB M10): its address box is a combo box, read through its Value, and kept
/// because the profile's history holds the page. Run against a scratch Zen
/// (`zen.exe -no-remote -profile <scratch>`), never the person's, showing a page that opens a
/// new address every few seconds (its session is written at most every 15 s, so the page in
/// front is newer than it); the address shown must begin with `FLASHRAIL_EXPECT_PREFIX` and be
/// one the session file does not hold:
///
/// ```text
/// FLASHRAIL_TABS_WINDOW=<the scratch window, hex> FLASHRAIL_ZEN_PROFILE=<scratch> \
/// FLASHRAIL_EXPECT_PREFIX=<the pages' address before their number> \
/// cargo test --lib real_tabs::a_gecko_tab_in_front -- --ignored --nocapture
/// ```
#[test]
#[ignore]
#[cfg(windows)]
fn a_gecko_tab_in_front_newer_than_its_session_shows_its_address() {
    use std::sync::Arc;
    let window = std::env::var("FLASHRAIL_TABS_WINDOW").expect("the scratch window");
    let window = isize::from_str_radix(window.trim_start_matches("0x"), 16).expect("a handle");
    let profile = std::path::PathBuf::from(
        std::env::var("FLASHRAIL_ZEN_PROFILE").expect("the scratch profile"),
    );
    let prefix = std::env::var("FLASHRAIL_EXPECT_PREFIX").expect("the pages' address");
    let open = crate::uia::Open {
        window,
        browser: "Zen".to_string(),
        family: Family::Firefox,
        program: None,
    };

    // The read alone: the combo box's text for the tab in front, unvouched.
    let read = crate::uia::read_window(&open);
    let front = read.iter().find(|tab| tab.active).expect("a tab in front");
    println!("front tab {:?}: field {:?}", front.title, front.address);
    assert!(
        front.address.is_some(),
        "the address box was not read: {read:#?}"
    );

    // The whole read: the session file for every tab it holds, the box for the tab in front
    // it does not, kept where the scratch profile's history holds it.
    let scratch = tempfile::tempdir().expect("a folder for the copies");
    let copies = Arc::new(crate::browsers::Copies::default());
    let profiles = vec![crate::browsers::Profile {
        browser: "Zen".to_string(),
        family: Family::Firefox,
        name: "scratch".to_string(),
        program: None,
        history: Some(profile.join("places.sqlite")),
        bookmarks: None,
    }];
    let into = scratch.path().to_path_buf();
    let vouch: crate::uia::Vouch = Arc::new(move |browser: &str, forms: &[String]| {
        crate::browsers::visited_in(&profiles, browser, forms, &into, &copies)
    });
    let threads = crate::threads::Threads::new().expect("the threads");
    let finder = profile.clone();
    let tabs = crate::uia::OpenTabs::new(threads.quitting())
        .with_profiles(Arc::new(move |_: &[u32]| vec![finder.clone()]));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .expect("a runtime");
    let windows = [open];
    let asked = runtime.block_on(async {
        let first = tabs.of(&windows, &vouch).await;
        if first.late {
            tabs.landed(&windows, &vouch).await
        } else {
            first.tabs
        }
    });
    let front = asked.iter().find(|tab| tab.active).expect("a tab in front");
    println!("front tab {:?}: shown {:?}", front.title, front.address);
    let shown = front.address.as_deref().unwrap_or_default();
    assert!(
        shown.starts_with(&prefix),
        "the tab in front showed {shown:?}, not a page under {prefix:?}"
    );
    // From the address box, not the session file: the file does not hold it.
    let (file, _) = crate::gecko_sessions::session_file(&profile).expect("a session file");
    let saved = crate::gecko_sessions::parse(std::io::BufReader::new(
        std::fs::File::open(&file).expect("the session file"),
    ))
    .expect("the session file reads");
    let held = saved
        .windows
        .iter()
        .flatten()
        .any(|tab| tab.address == shown);
    assert!(
        !held,
        "the session file had caught up with {shown:?}: run it again, the page moves on every few seconds"
    );
}
