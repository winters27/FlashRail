//! What browser search actually finds on this machine.
//!
//! Ignored by default, like the other probes: it reads whatever browsers are
//! installed here, so what it prints is a fact about this computer rather than
//! about the code. Run it deliberately.
//!
//!     cargo test --test probe_browsers -- --ignored --nocapture

use std::time::Instant;

use flashrail_core::browsers::{self, Want};

fn scratch() -> std::path::PathBuf {
    std::env::temp_dir().join("flashrail-browser-probe")
}

#[test]
#[ignore = "reads the browsers installed on this machine"]
fn report_profiles() {
    let profiles = browsers::profiles();
    println!("{} profile(s)", profiles.len());

    for profile in &profiles {
        let size = profile
            .history
            .as_ref()
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| format!("{:.1} MB", m.len() as f64 / 1e6))
            .unwrap_or_else(|| "-".into());

        println!(
            "   {:8} {:34} {:?}  history {:>8}  bookmarks {}",
            profile.browser,
            profile.name,
            profile.family,
            size,
            profile.bookmarks.is_some(),
        );
    }

    assert!(!profiles.is_empty(), "no browser profiles found at all");
}

#[test]
#[ignore = "reads the browsers installed on this machine"]
fn report_search() {
    let scratch = scratch();
    let copies = browsers::Copies::default();

    for query in ["github", "docs", "a"] {
        // Twice: the first pays for the copy, the second is what somebody
        // typing actually waits for.
        let cold = Instant::now();
        let hits = browsers::search(query, 8, Want::default(), &scratch, &copies);
        let cold = cold.elapsed();

        let warm = Instant::now();
        let again = browsers::search(query, 8, Want::default(), &scratch, &copies);
        let warm = warm.elapsed();

        println!();
        println!(
            "{query:?}: {} hit(s), {} ms cold, {} ms warm",
            hits.len(),
            cold.as_millis(),
            warm.as_millis(),
        );
        assert_eq!(hits.len(), again.len(), "two identical searches disagreed");

        for hit in hits.iter().take(6) {
            let kind = if hit.bookmark { "saved" } else { "visited" };
            println!(
                "   {:7} {:8} {:3} {}",
                kind,
                hit.browser,
                hit.visits,
                truncate(&hit.title, 58),
            );
        }
    }
}

fn truncate(text: &str, at: usize) -> String {
    if text.chars().count() <= at {
        return text.to_string();
    }

    text.chars().take(at.saturating_sub(1)).collect::<String>() + "…"
}

#[test]
#[ignore = "reads the browsers installed on this machine"]
fn report_programs_behind_the_browsers() {
    println!("default browser: {:?}", browsers::default_browser());
    println!();

    println!("registered with Windows:");
    for (name, path) in browsers::installed_browsers() {
        println!("   {name:24} {}", path.display());
    }

    println!();
    println!("matched to the profiles that were found:");
    for profile in browsers::profiles() {
        println!(
            "   {:8} -> {:?}",
            profile.browser,
            browsers::browser_exe(&profile.browser),
        );
    }
}

#[test]
#[ignore = "reads the browsers installed on this machine"]
fn report_icons_resolve() {
    // One cache for this probe, rather than the process-wide one this used
    // to reach for.
    let icons = flashrail_core::icons::Icons::new(None);

    let mut checked = 0;

    for (name, path) in browsers::installed_browsers() {
        let icon = icons.data_uri(&path.to_string_lossy());
        println!(
            "   {name:24} {}",
            icon.as_ref()
                .map(|uri| format!("{} bytes", uri.len()))
                .unwrap_or_else(|| "NO ICON".into()),
        );
        checked += 1;
    }

    assert!(checked > 0, "no browsers to check");

    let default = browsers::default_browser().expect("a default browser");
    let icon = icons.data_uri(&default.to_string_lossy());
    println!();
    println!("default browser icon: {:?}", icon.map(|u| u.len()));
}

/// One Marionette packet read from `stream`: `<length>:<json>`.
fn packet(stream: &mut std::net::TcpStream) -> serde_json::Value {
    use std::io::Read;
    let mut length = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        stream.read_exact(&mut byte).expect("a packet");
        if byte[0] == b':' {
            break;
        }
        length.push(byte[0]);
    }
    let length: usize = String::from_utf8(length)
        .expect("a length")
        .parse()
        .expect("a length");
    let mut body = vec![0u8; length];
    stream.read_exact(&mut body).expect("a body");
    serde_json::from_slice(&body).expect("a packet of JSON")
}

/// Marionette's `command` asked over `stream` with `params`, as message `id`; its answer.
fn marionette(
    stream: &mut std::net::TcpStream,
    id: u32,
    command: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    use std::io::Write;
    let asked = serde_json::json!([0, id, command, params]).to_string();
    write!(stream, "{}:{asked}", asked.len()).expect("asked");
    let answer = packet(stream);
    assert!(
        answer[2].is_null(),
        "Marionette refused {command}: {answer}"
    );
    answer
}

/// A new tab at `url` in the Edge whose DevTools endpoint is on `port`.
fn edge_visit(port: u16, url: &str) {
    use std::io::{Read, Write};
    let mut stream =
        std::net::TcpStream::connect(("127.0.0.1", port)).expect("Edge's DevTools port");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .expect("a read timeout");
    write!(
        stream,
        "PUT /json/new?{url} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    )
    .expect("asked");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    assert!(
        answer.starts_with("HTTP/1.1 200"),
        "Edge refused the page: {answer}"
    );
}

/// **How late the remembered pages answer beside the files and the tabs** (CB4B m6): a scratch
/// Edge and a scratch Zen, both headless, their profiles under `FLASHRAIL_PROBE_BROWSERS`
/// (`Local` and `Roaming`, which this process takes as `LOCALAPPDATA` and `APPDATA`, so they are
/// the only profiles found), are browsed to a page of the probe's own server (Edge through its
/// DevTools port `FLASHRAIL_PROBE_EDGE_PORT`, Zen through Marionette on
/// `FLASHRAIL_PROBE_ZEN_PORT`). After Chromium's history commit a summon begins, and five
/// keystrokes are searched outside the index one after another, each read off the core's own
/// `timings` ("files", "browser tabs", "browser pages"). A keystroke's pages land after the
/// offers when they took longer than both the files and the tabs: the launcher shows the offers
/// once those have answered and polls the pages once.
#[test]
#[ignore = "drives the scratch browsers FLASHRAIL_PROBE_BROWSERS names"]
fn how_late_the_pages_answer_on_scratch_browsers() {
    use std::io::{BufRead, Write};
    use std::time::Duration;
    let Some(root) = std::env::var_os("FLASHRAIL_PROBE_BROWSERS").map(std::path::PathBuf::from)
    else {
        println!("FLASHRAIL_PROBE_BROWSERS is not set");
        return;
    };
    let port = |name: &str| -> u16 {
        std::env::var(name)
            .ok()
            .and_then(|port| port.parse().ok())
            .unwrap_or_else(|| panic!("{name} is not set"))
    };
    let (edge, zen) = (
        port("FLASHRAIL_PROBE_EDGE_PORT"),
        port("FLASHRAIL_PROBE_ZEN_PORT"),
    );
    let rounds: usize = std::env::var("FLASHRAIL_PROBE_ROUNDS")
        .ok()
        .and_then(|rounds| rounds.parse().ok())
        .unwrap_or(12);
    std::env::set_var("LOCALAPPDATA", root.join("Local"));
    std::env::set_var("APPDATA", root.join("Roaming"));
    let profiles = browsers::profiles();
    for profile in &profiles {
        println!(
            "profile {} {} {:?}",
            profile.browser, profile.name, profile.history
        );
    }
    assert!(
        profiles.iter().any(|profile| profile.browser == "Edge")
            && profiles.iter().any(|profile| profile.browser == "Zen")
            && profiles.len() == 2,
        "the scratch profiles alone were not found"
    );

    // Every page of this server is titled "Probe example page <path>".
    let server = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let site = server.local_addr().expect("its address").port();
    // A thread for each connection: a browser opens sockets ahead of its requests and may send
    // nothing on them.
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            std::thread::spawn(move || {
                let mut reader = std::io::BufReader::new(stream.try_clone().expect("the stream"));
                let mut first = String::new();
                let _ = reader.read_line(&mut first);
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).map_or(true, |read| read == 0) || line == "\r\n"
                    {
                        break;
                    }
                }
                let body =
                    format!("<!doctype html><title>Probe example page {path}</title><p>{path}");
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\
                 Connection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    let mut zen_stream =
        std::net::TcpStream::connect(("127.0.0.1", zen)).expect("Zen's Marionette port");
    zen_stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("a read timeout");
    let _ = packet(&mut zen_stream);
    marionette(
        &mut zen_stream,
        1,
        "WebDriver:NewSession",
        serde_json::json!({}),
    );

    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("a data folder");
    let paths = flashrail_core::paths::Paths::new(
        data.clone(),
        flashrail_core::paths::Install::Development,
        &data,
        &flashrail_core::paths::workspace_root(),
    );
    let core = flashrail_core::core::Core::build(
        flashrail_core::core::Config {
            paths,
            startup: std::sync::Arc::new(flashrail_core::startup::FakeStartup::new()),
        },
        std::sync::Arc::new(flashrail_core::presenter::FakeShell::new()),
        std::sync::Arc::new(flashrail_core::platform::FakePlatform::new()),
    )
    .expect("a core");
    let runtime = core.threads.handle().clone();
    let indexed = r"C:\Sill\crates".to_string();
    let mut prefs = runtime.block_on(async { core.prefs.inner.lock().await.clone() });
    prefs.hotkey.summon.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    prefs.files.enabled = true;
    prefs.files.roots.clear();
    prefs.files.only_in = vec![indexed.clone()];
    prefs.browsers.enabled = true;
    prefs.browsers.history = true;
    prefs.browsers.bookmarks = true;
    prefs.browsers.tabs = true;
    prefs.browsers.tabs_firefox = false;
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core, prefs,
        ))
        .expect("saved");
    runtime
        .block_on(flashrail_core::commands::search::index_folder(
            core, indexed, true,
        ))
        .expect("indexed");
    let deadline = Instant::now() + Duration::from_secs(120);
    let mut last = (0, Instant::now());
    while Instant::now() < deadline {
        let now = core.catalog.indexed();
        if now != last.0 {
            last = (now, Instant::now());
        } else if now > 0 && last.1.elapsed() > Duration::from_secs(3) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("{} files indexed", core.catalog.indexed());

    let took = |before: &flashrail_core::timing::Report,
                after: &flashrail_core::timing::Report,
                name: &str| {
        let total = |report: &flashrail_core::timing::Report| {
            report
                .sources
                .iter()
                .find(|cost| cost.name == name)
                .map_or(0, |cost| cost.total_us)
        };
        (total(after) - total(before)) as f64 / 1000.0
    };
    // (keystroke, files, tabs, pages, pages found)
    let mut seen: Vec<(usize, f64, f64, f64, usize)> = Vec::new();
    let mut id = 2;
    println!("round key query      files ms  tabs ms  pages ms  late by ms  pages");
    for round in 0..rounds {
        let url = format!("http://127.0.0.1:{site}/round-{round}");
        edge_visit(edge, &url);
        marionette(
            &mut zen_stream,
            id,
            "WebDriver:Navigate",
            serde_json::json!({ "url": url }),
        );
        id += 1;
        // Chromium commits its history about every 10 s.
        std::thread::sleep(Duration::from_secs(12));
        core.history_copies.forget();
        for (key, query) in ["exa", "exam", "examp", "exampl", "example"]
            .iter()
            .enumerate()
        {
            let before = core.timings.report();
            let (handed, apart) = std::sync::mpsc::channel();
            runtime
                .block_on(flashrail_core::commands::search::search_elsewhere(
                    core,
                    query.to_string(),
                    None,
                    Some(Box::new(move |found| {
                        let _ = handed.send(found.map(|found| found.pages.len()));
                    })),
                ))
                .expect("searched");
            let pages = apart
                .recv_timeout(Duration::from_secs(10))
                .expect("the pages never came")
                .expect("the page search failed");
            let after = core.timings.report();
            let (files, tabs, paged) = (
                took(&before, &after, "files"),
                took(&before, &after, "browser tabs"),
                took(&before, &after, "browser pages"),
            );
            let late = paged - files.max(tabs);
            println!(
                "{round:5} {key:3} {query:9} {files:9.1} {tabs:8.1} {paged:9.1} {late:11.1} {pages:6}"
            );
            seen.push((key, files, tabs, paged, pages));
            std::thread::sleep(Duration::from_millis(150));
        }
    }
    for (what, first) in [("first keystrokes", true), ("later keystrokes", false)] {
        let these: Vec<_> = seen.iter().filter(|seen| (seen.0 == 0) == first).collect();
        let late: Vec<f64> = these
            .iter()
            .map(|(_, files, tabs, paged, _)| paged - files.max(*tabs))
            .filter(|late| *late > 0.0)
            .collect();
        let mean = |values: &[f64]| values.iter().sum::<f64>() / values.len().max(1) as f64;
        let most = |values: &[f64]| values.iter().copied().fold(0.0, f64::max);
        let paged: Vec<f64> = these.iter().map(|seen| seen.3).collect();
        let files: Vec<f64> = these.iter().map(|seen| seen.1).collect();
        let tabs: Vec<f64> = these.iter().map(|seen| seen.2).collect();
        println!(
            "{what}: {} of {} pages answers after the files and tabs, late by {:.1} ms mean, \
             {:.1} ms most; pages {:.1} ms mean, {:.1} most; files {:.1} mean, {:.1} most; tabs \
             {:.1} mean, {:.1} most; no pages found {}",
            late.len(),
            these.len(),
            mean(&late),
            most(&late),
            mean(&paged),
            most(&paged),
            mean(&files),
            most(&files),
            mean(&tabs),
            most(&tabs),
            these.iter().filter(|seen| seen.4 == 0).count(),
        );
    }
    core.shutdown();
}
