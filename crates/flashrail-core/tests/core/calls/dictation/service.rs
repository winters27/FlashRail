//! `dictation::service`: one dictation, from the recording to the text.

use flashrail_core::dictation::models::DictationSettings;

/// A cloud provider and a whisper server somebody named are used as
/// configured, with no server started; the bundled server is asked for only
/// when "local" names no address, and its absence is the error.
#[test]
fn local_provider_config() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let config = |settings: &DictationSettings| {
        core.threads
            .handle()
            .block_on(flashrail_core::dictation::service::local_provider_config(core, settings))
    };

    let cloud = DictationSettings {
        provider_id: "groq".to_string(),
        ..DictationSettings::default()
    };
    let (provider, lease) = config(&cloud).expect("a cloud provider needs no server");
    assert!(lease.is_none());
    assert_eq!(provider.base_url, cloud.provider.base_url);

    let mut elsewhere = DictationSettings {
        provider_id: "local".to_string(),
        ..DictationSettings::default()
    };
    elsewhere.provider.base_url = Some(" http://192.0.2.7:8080 ".to_string());
    let (provider, lease) = config(&elsewhere).expect("a named server is used as named");
    assert!(lease.is_none());
    assert_eq!(provider.base_url.as_deref(), Some(" http://192.0.2.7:8080 "));

    let bundled = DictationSettings {
        provider_id: "local".to_string(),
        model_id: "small.en".to_string(),
        ..DictationSettings::default()
    };
    let Err(missing) = config(&bundled) else {
        panic!("the bundled server is not installed");
    };
    assert!(missing.to_string().contains("not installed"), "{missing}");
    assert!(!core.whisper.is_running());
}

/// A whisper server on this machine that answers one request with `body`,
/// handing back the request line it was sent.
fn one_answer(body: &'static str) -> (String, std::thread::JoinHandle<String>) {
    use std::io::{BufRead, BufReader, Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = format!("http://{}", listener.local_addr().expect("its address"));
    let serving = std::thread::spawn(move || {
        let (stream, _) = listener.accept().expect("the request");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .expect("a timeout");
        let mut reader = BufReader::new(stream.try_clone().expect("the stream"));
        let mut first = String::new();
        reader.read_line(&mut first).expect("the request line");
        let mut length = 0usize;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("a header");
            if header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().expect("a length");
                }
            }
        }
        let mut sent = vec![0u8; length];
        reader.read_exact(&mut sent).expect("the recording");
        let mut stream = stream;
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .expect("the answer");
        first.trim().to_string()
    });
    (address, serving)
}

/// A recording goes to the server the settings name, its transcript is
/// recorded with how long was spoken, then copied and pasted.
#[test]
fn transcribe_and_deliver() {
    use flashrail_core::dictation::capture::CapturedClip;
    use flashrail_core::dictation::history::Entry;
    use flashrail_core::dictation::paste::Target;
    use flashrail_core::dictation::service::DictationRecorded;
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;
    let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Entry>::new()));
    let into = recorded.clone();
    let _listening = core
        .bus
        .subscribe::<DictationRecorded>(move |entry| into.lock().unwrap().push(entry.clone()));

    let (address, serving) = one_answer(r#"{ "text": " hello   there " }"#);
    let mut settings = DictationSettings {
        provider_id: "local".to_string(),
        model_id: "small.en".to_string(),
        ..DictationSettings::default()
    };
    settings.provider.base_url = Some(address);

    // A tenth of a second at 16 kHz.
    let clip = CapturedClip {
        samples: vec![0.1; 1600],
        sample_rate: 16_000,
    };
    core.threads
        .handle()
        .block_on(flashrail_core::dictation::service::transcribe_and_deliver(
            core,
            clip,
            settings,
            Some("Notepad".to_string()),
            Target::default(),
        ))
        .expect("transcribed and delivered");

    assert_eq!(serving.join().expect("the server ran"), "POST /inference HTTP/1.1");
    let entries = recorded.lock().unwrap().clone();
    assert_eq!(entries.len(), 1);
    let entry = &entries[0];
    assert_eq!(entry.text, "hello there");
    assert_eq!(entry.words, 2);
    assert_eq!(entry.spoken_ms, 100);
    assert_eq!(entry.provider, "local");
    assert_eq!(entry.model, "small.en");
    assert_eq!(entry.app.as_deref(), Some("Notepad"));
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardText("hello there".to_string()),
            PlatformCall::Paste,
        ]
    );
}

/// The transcript is put on the clipboard, then Ctrl+V is pressed.
#[test]
fn paste() {
    use flashrail_core::platform::PlatformCall;

    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());

    let pasted = flashrail_core::dictation::service::paste(
        built.core,
        "typed for you",
        flashrail_core::dictation::paste::Target::default(),
    )
    .expect("pasted");
    assert!(pasted);
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::SetClipboardText("typed for you".to_string()),
            PlatformCall::Paste,
        ]
    );
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("typed for you"));
}
