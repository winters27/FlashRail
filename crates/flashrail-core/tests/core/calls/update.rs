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
