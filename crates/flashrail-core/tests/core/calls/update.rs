//! `update`: where the check for a newer Flashrail has got to.

use flashrail_core::update::{Progress, UpdateChanged};

/// A change is held by the core and published once; the same state again is not news.
#[test]
fn announce() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _listening = core
        .bus
        .subscribe::<UpdateChanged>(move |progress| into.lock().unwrap().push(progress.clone()));

    let found = Progress::Available {
        version: "9.9.9".to_string(),
        notes: None,
    };
    flashrail_core::update::announce(core, found.clone());
    flashrail_core::update::announce(core, found.clone());
    flashrail_core::update::announce(core, Progress::UpToDate);

    assert_eq!(*seen.lock().unwrap(), vec![found, Progress::UpToDate]);
    assert_eq!(core.updates.read().0, Progress::UpToDate);
}

/// A window that opens reads what the core holds, and the version running.
#[test]
fn state() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;

    let fresh = flashrail_core::update::state(core);
    assert_eq!(fresh.progress, Progress::Unknown);
    assert_eq!(fresh.current, env!("CARGO_PKG_VERSION"));
    assert!(!fresh.checked_recently);

    let ready = Progress::Ready {
        version: "9.9.9".to_string(),
    };
    flashrail_core::update::announce(core, ready.clone());
    assert_eq!(flashrail_core::update::state(core).progress, ready);
}

/// A release described the way `latest.json` describes it, for each of three answers.
const NEWER: &str = r#"{
  "version": "v99.0.0",
  "notes": "Faster everything.",
  "pub_date": "2026-11-18T00:00:00Z",
  "platforms": {
    "windows-x86_64": { "signature": "s", "url": "https://example.invalid/Flashrail_99.0.0_x64_en-US.msi" },
    "windows-x86_64-msi": { "signature": "s", "url": "https://example.invalid/Flashrail_99.0.0_x64_en-US.msi" },
    "windows-x86_64-nsis": { "signature": "s", "url": "https://example.invalid/Flashrail_99.0.0_x64-setup.exe" }
  }
}"#;

/// A server on this machine that answers one request with `body`.
fn one_answer(status: &'static str, body: &'static str) -> (String, std::thread::JoinHandle<()>) {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = format!("http://{}/latest.json", listener.local_addr().expect("its address"));
    let serving = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the request");
        let mut reader = BufReader::new(stream.try_clone().expect("the stream"));
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).expect("a header");
            if line.trim().is_empty() {
                break;
            }
        }
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the answer");
    });
    (address, serving)
}

/// A newer release is offered with its notes; the same version is up to date; a refusal says why.
#[test]
fn check() {
    let run = |status: &'static str, body: &'static str| {
        let temp = crate::support::data_dir();
        let core = crate::support::core_in(temp.path()).core;
        let (address, serving) = one_answer(status, body);
        core.threads
            .handle()
            .block_on(flashrail_core::update::check_at(core, &[address.as_str()], true));
        serving.join().expect("the server");
        core.updates.read().0
    };

    assert_eq!(
        run("200 OK", NEWER),
        Progress::Available {
            version: "99.0.0".into(),
            notes: Some("Faster everything.".into())
        }
    );
    let same = Box::leak(
        NEWER
            .replace("v99.0.0", env!("CARGO_PKG_VERSION"))
            .into_boxed_str(),
    );
    assert_eq!(run("200 OK", same), Progress::UpToDate);
    match run("404 Not Found", "") {
        Progress::Failed { why } => assert!(why.ends_with("answered 404 Not Found"), "{why}"),
        other => panic!("a refused request is a failed check, not {other:?}"),
    }
}

/// A key made for this case alone, and its signature of `PAYLOAD` as
/// `FlashRail-99.0.0-setup.exe`, both as `tauri signer` writes them.
const TEST_KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDlFNDA3MkIxQ0ZFMDkwODEKUldTQmtPRFBzWEpBbmdjRThMdkp3NnZIcTg1d1pjbytFRXBrK1BJeWxTcGFJU0lxT0MxNXpNTXEK";
const TEST_SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTQmtPRFBzWEpBbm1PQnk1MDRkU1Bxa25HUkFLdGJMaXlzektWOWpZbDlYWklzQlYybE83QVdIT3ZvVEovbllqdXNmd0VIM2JUNC9MMTg0bGVqT3ZCWFFHSU9VckwvVVFFPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk3MTU5MjkwCWZpbGU6Rmxhc2hSYWlsLTk5LjAuMC1zZXR1cC5leGUKTHYzWWs0OGpkZDcwWWU1T29sNDRDOW93RlBNZ24rTU51V1ZZNU1MOFdNZm1WK2h3UzFuWktXU2VIWUJxMVJzcHZIRVppTmJzVEl3MmxUMDFycGdJRHc9PQo=";
const PAYLOAD: &[u8] = b"the next FlashRail";

/// A server on this machine with one release on it, signed for 99.0.0, whose setup program is
/// `payload`; its address. It answers until the process ends.
fn release(version: &str, payload: &'static [u8]) -> String {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("its address"));
    let latest = serde_json::json!({
        "version": version,
        "platforms": { "windows-x86_64": { "signature": TEST_SIGNATURE, "url": format!("{base}/setup.exe") } },
    })
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("a request");
            let mut asked = String::new();
            let mut reader = BufReader::new(stream.try_clone().expect("the stream"));
            reader.read_line(&mut asked).expect("what is asked for");
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|read| read > 2) {
                line.clear();
            }
            let body = if asked.contains("/setup.exe") { payload } else { latest.as_bytes() };
            let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(head.as_bytes()).expect("the answer");
            stream.write_all(body).expect("the answer");
        }
    });
    format!("{base}/latest.json")
}

/// The update on offer is downloaded, proved to be ours and run; anything else is thrown away,
/// never run, and the offer stays.
#[test]
fn install() {
    let run = |version: &str, payload: &'static [u8]| {
        let temp = crate::support::data_dir();
        let built = crate::support::core_in(temp.path());
        let core = built.core;
        let address = release(version, payload);
        let runtime = core.threads.handle();
        runtime.block_on(flashrail_core::update::check_at(core, &[&address], true));
        let offered = core.updates.read().0;
        let ran = runtime.block_on(flashrail_core::update::install_at(core, &[&address], TEST_KEY));
        let folder = temp.path().join("update");
        let left = std::fs::read_dir(&folder).map_or(0, |files| files.count());
        let started: Vec<_> = built
            .platform
            .calls()
            .into_iter()
            .filter(|call| matches!(call, flashrail_core::platform::PlatformCall::Start { .. }))
            .collect();
        (ran, offered, core.updates.read().0, started, folder, left)
    };

    let (ran, _, now, started, folder, left) = run("99.0.0", PAYLOAD);
    assert_eq!(ran, Ok(()));
    assert_eq!(now, Progress::Ready { version: "99.0.0".into() });
    assert_eq!(left, 1);
    assert_eq!(
        started,
        vec![flashrail_core::platform::PlatformCall::Start {
            program: folder.join("FlashRail-99.0.0-setup.exe").to_string_lossy().into_owned(),
            parameters: "/UPDATE".into(),
        }]
    );

    let refused = Err("the download is not a genuine FlashRail, so it was discarded".to_string());
    for (version, payload, what) in [
        ("99.0.0", &b"the next FlashRai1"[..], "a changed setup program"),
        ("99.1.0", PAYLOAD, "an older setup program offered as a newer one"),
    ] {
        let (ran, offered, now, started, _, left) = run(version, payload);
        assert_eq!(ran, refused, "{what}");
        assert_eq!(now, offered, "{what}: the offer stays");
        assert!(started.is_empty(), "{what} was run");
        assert_eq!(left, 0, "{what} was left on the disk");
    }
}

/// With nothing on offer, pressing the button downloads nothing.
#[test]
fn install_at() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let ran = core
        .threads
        .handle()
        .block_on(flashrail_core::update::install_at(core, &[], TEST_KEY));
    assert_eq!(ran, Err("there is no update to install".to_string()));
    assert_eq!(core.updates.read().0, Progress::Unknown);
}

/// The three keys of today's release, and a description with no Windows build refused.
#[test]
fn parse_latest() {
    assert_eq!(
        flashrail_core::update::parse_latest(NEWER),
        Ok(flashrail_core::update::Release {
            version: "99.0.0".into(),
            notes: Some("Faster everything.".into()),
            platforms: vec![
                "windows-x86_64".into(),
                "windows-x86_64-msi".into(),
                "windows-x86_64-nsis".into()
            ],
            setup: flashrail_core::update::Setup {
                url: "https://example.invalid/Flashrail_99.0.0_x64_en-US.msi".into(),
                signature: "s".into(),
            },
        })
    );
    assert_eq!(
        flashrail_core::update::parse_latest(r#"{ "version": "1.0.0", "platforms": { "darwin-aarch64": {} } }"#),
        Err("the newest release has no build for Windows".to_string())
    );
}

/// The channel and its key are v0.4.8's, as the frozen `tauri.conf.json` names them.
#[test]
fn constants() {
    let text = std::fs::read_to_string(
        flashrail_core::paths::workspace_root().join("src-tauri/tauri.conf.json"),
    )
    .expect("the frozen tauri.conf.json is readable");
    let config: serde_json::Value = serde_json::from_str(&text).expect("it is JSON");

    assert_eq!(
        config["plugins"]["updater"]["pubkey"].as_str(),
        Some(flashrail_core::update::UPDATER_PUBKEY)
    );
    assert_eq!(
        config["plugins"]["updater"]["endpoints"],
        serde_json::json!(flashrail_core::update::UPDATER_ENDPOINTS)
    );
    // The channel is shared until the feed moves at ship; the product it names is Flashrail.
    assert_eq!(config["productName"].as_str(), Some("Sill"));
    assert_eq!(flashrail_core::update::PRODUCT_NAME, "Flashrail");
}
