//! The shipped actions that open an address hand it to the core's platform, then step aside.

use flashrail_core::action::ActionCtx;
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::platform::PlatformCall;
use flashrail_core::presenter::{Call, Dismiss};

use crate::support::core_in;

fn run(built: &crate::support::Built, id: &str, object: &Object) -> Result<String, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    let ctx = ActionCtx::new(built.core);
    built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ctx, action.as_ref(), object))
        .map(|outcome| outcome.message)
}

/// A web search opens the engine the core's preferences name, with the words in it.
#[test]
fn search_web() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "webSearch": { "customUrl": "https://search.example.org/?q={query}" } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let words = Object {
        kind: ObjectKind::Search,
        id: "search".into(),
        target: "flashrail".into(),
        title: "Search for flashrail".into(),
        mode: "test".into(),
        address: None,
        program: None,
    };

    assert_eq!(run(&built, "flashrail.searchWeb", &words), Ok("Searched for flashrail".to_string()));
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://search.example.org/?q=flashrail".into(),
            with: None
        }]
    );
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));
}

/// **A fallback command's web search opens its own address** (D235 b, d, f): the row names the
/// command, the words are percent-encoded into its address, Copy Search URL copies the address
/// the open would open, an address of one's own with a scheme Flashrail does not open is refused
/// before anything is handed over or copied, and a command the preferences no longer hold is
/// refused by name. With no browser picked the Windows default opens it.
#[test]
fn a_fallback_command_searches_with_its_own_address() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "version": 1, "migrated": 6, "search": { "fallbacks": [
            "youtube",
            { "name": "Bad", "url": "javascript:alert('{query}')" },
            "quickAi"
        ] } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let row = |id: &str| Object {
        kind: ObjectKind::Search,
        id: id.into(),
        target: "rust & go".into(),
        title: "A fallback".into(),
        mode: "websearch".into(),
        address: None,
        program: None,
    };
    let youtube = "https://www.youtube.com/results?search_query=rust%20%26%20go";
    assert_eq!(
        run(&built, "flashrail.searchWeb", &row("fallback:youtube")),
        Ok("Searched for rust & go".to_string())
    );
    assert!(run(&built, "flashrail.copySearchUrl", &row("fallback:youtube")).is_ok());
    let bad = row("fallback:custom:javascript:alert('{query}')");
    assert!(run(&built, "flashrail.searchWeb", &bad).is_err());
    assert!(run(&built, "flashrail.copySearchUrl", &bad).is_err());
    let gone = run(&built, "flashrail.searchWeb", &row("fallback:google"));
    assert_eq!(
        gone,
        Err("A fallback is no longer one of your fallback commands".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::Open {
                target: youtube.into(),
                with: None
            },
            PlatformCall::SetClipboardText(youtube.into()),
        ]
    );
}

/// **A web search opens in the browser picked, while its program is there** (D235 c, CB3 M10):
/// `search.webBrowser` naming an installed browser opens the search in that program; with the
/// program gone, in the Windows default.
#[test]
fn a_web_search_opens_in_the_browser_picked_while_it_is_installed() {
    let temp = crate::support::data_dir();
    let program = temp.path().join("stand-in browser.exe");
    std::fs::write(&program, b"").expect("a program");
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "version": 1, "migrated": 6, "search": {
            "fallbacks": ["google"], "webBrowser": "Stand-in"
        } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    built
        .platform
        .set_installed_browsers(vec![("Stand-in".into(), program.clone())]);
    let row = Object {
        kind: ObjectKind::Search,
        id: "fallback:google".into(),
        target: "cats".into(),
        title: "Google Search".into(),
        mode: "websearch".into(),
        address: None,
        program: None,
    };
    let google = "https://www.google.com/search?q=cats";
    assert!(run(&built, "flashrail.searchWeb", &row).is_ok());
    std::fs::remove_file(&program).expect("the program gone");
    assert!(run(&built, "flashrail.searchWeb", &row).is_ok());
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::Open {
                target: google.into(),
                with: Some(program.to_string_lossy().into_owned())
            },
            PlatformCall::Open {
                target: google.into(),
                with: None
            },
        ]
    );
}

/// **A fallback row's panel is Open and Copy Search URL; Quick AI's is Open** (D235 d): the
/// primary entry is titled Open on every fallback row, Copy Search URL is offered only where
/// there is an address to copy, and nothing else is.
#[test]
fn a_fallback_rows_panel_is_open_and_copy_search_url() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let panel = |id: &str| {
        let object = flashrail_core::commands::launch::ObjectRef {
            id: id.into(),
            mode: "websearch".into(),
            target: "qqzzv".into(),
            title: "A fallback".into(),
            address: None,
            program: None,
        };
        built
            .core
            .threads
            .handle()
            .block_on(flashrail_core::commands::launch::actions_for(
                built.core,
                "websearch".into(),
                Some(object),
            ))
            .expect("the actions")
            .into_iter()
            .map(|action| (action.id, action.title, action.primary))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        panel("fallback:google"),
        [
            ("flashrail.searchWeb".to_string(), "Open".to_string(), true),
            (
                "flashrail.copySearchUrl".to_string(),
                "Copy Search URL".to_string(),
                false
            ),
        ]
    );
    assert_eq!(
        panel("fallback:quickAi"),
        [("flashrail.searchWeb".to_string(), "Open".to_string(), true)]
    );
}

/// An address is opened as it is, and the launcher goes away.
#[test]
fn open_url() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let page = Object {
        kind: ObjectKind::Url,
        id: "page".into(),
        target: "https://example.com/page".into(),
        title: "Example".into(),
        mode: "test".into(),
        address: None,
        program: None,
    };

    assert!(run(&built, "flashrail.openUrl", &page).is_ok());
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://example.com/page".into(),
            with: None
        }]
    );
    assert!(built.shell.calls().contains(&Call::Dismiss(Dismiss::Restore)));

    let refused = Object {
        target: "file:///C:/Windows/System32/calc.exe".into(),
        ..page
    };
    assert!(run(&built, "flashrail.openUrl", &refused).is_err());
    assert_eq!(built.platform.calls().len(), 1, "a refused address is never handed over");
}

/// **A remembered page opens in the browser it came from** (D217 h), and Open in Default
/// Browser hands it to whatever Windows has for addresses; a browser whose program has gone since
/// the search leaves the page to the default browser (CB2 m7).
#[test]
fn a_remembered_page_opens_in_the_browser_it_came_from() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let installed = temp.path().join("Zen Browser");
    std::fs::create_dir_all(&installed).expect("a folder");
    std::fs::write(installed.join("zen.exe"), b"").expect("a program");
    let zen = installed.join("zen.exe");
    let zen = zen.to_str().expect("a path");
    let page = Object {
        kind: ObjectKind::Url,
        id: "browser:https://example.com/page".into(),
        target: "https://example.com/page".into(),
        title: "Example".into(),
        mode: "url".into(),
        address: None,
        program: Some(zen.into()),
    };

    assert!(run(&built, "flashrail.openUrl", &page).is_ok());
    assert!(run(&built, "flashrail.browser.openInDefault", &page).is_ok());
    // A program that is no browser Flashrail knows is never started with the address.
    let stranger = Object {
        program: Some(r"C:\Tools\notabrowser.exe".into()),
        ..page.clone()
    };
    assert!(run(&built, "flashrail.openUrl", &stranger).is_ok());
    let gone = Object {
        program: Some(
            temp.path()
                .join("Gone")
                .join("zen.exe")
                .to_string_lossy()
                .into_owned(),
        ),
        ..page.clone()
    };
    assert!(run(&built, "flashrail.openUrl", &gone).is_ok());
    let open = |with: Option<&str>| PlatformCall::Open {
        target: "https://example.com/page".into(),
        with: with.map(str::to_string),
    };
    assert_eq!(
        built.platform.calls(),
        vec![open(Some(zen)), open(None), open(None), open(None)]
    );
}

/// An open tab's address is copied and opened in the default browser from the address its row
/// carries, and its title copied as it is (D217 b).
#[test]
fn a_tabs_address_and_title_are_copied_and_opened() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let tab = Object {
        kind: ObjectKind::BrowserTab,
        id: "browser-tab:1:k".into(),
        target: "1:0::Inbox".into(),
        title: "Inbox".into(),
        mode: "browser-tab".into(),
        address: Some("https://mail.example.com/inbox".into()),
        program: Some(r"C:\Edge\msedge.exe".into()),
    };

    assert!(run(&built, "flashrail.copyUrl", &tab).is_ok());
    assert!(run(&built, "flashrail.copyName", &tab).is_ok());
    assert!(run(&built, "flashrail.browser.openInDefault", &tab).is_ok());
    let calls = built.platform.calls();
    for wanted in [
        PlatformCall::SetClipboardText("https://mail.example.com/inbox".into()),
        PlatformCall::SetClipboardText("Inbox".into()),
        PlatformCall::Open {
            target: "https://mail.example.com/inbox".into(),
            with: None,
        },
    ] {
        assert!(calls.contains(&wanted), "{wanted:?} not in {calls:?}");
    }
}

/// A file is opened through the platform, as the shell would open it.
#[test]
fn launch() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("the file is written");
    let file = file.to_string_lossy().into_owned();

    assert_eq!(
        run(
            &built,
            "flashrail.launch",
            &Object {
                kind: ObjectKind::File,
                id: file.clone(),
                target: file.clone(),
                title: "notes.txt".into(),
                mode: "test".into(),
                address: None,
                program: None,
            },
        ),
        Ok("Opened notes.txt".to_string())
    );
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: file,
            with: None
        }]
    );
}

/// Enter on a console tool (mode `cli`) starts `cmd.exe` in a console of its own on the one
/// line `/v:off /s /k ""<path>""`, through the platform and not the shell's open; an
/// application of the same path is opened as it always was; a path the line cannot hold is
/// refused with the words a status line shows, and starts nothing.
#[test]
fn launch_a_console_tool() {
    use flashrail_core::helper::{command_prompt_path, Io, CREATE_NEW_CONSOLE};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let tool = |mode: &str, path: &str| Object {
        kind: ObjectKind::Application,
        id: format!("app:{path}"),
        target: path.into(),
        title: "rg".into(),
        mode: mode.into(),
        address: None,
        program: None,
    };

    let path = r"C:\Tools\a&b (c)\rg.exe";
    assert_eq!(run(&built, "flashrail.launch", &tool("cli", path)), Ok("Opened rg".to_string()));
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::StartConsole {
            program: command_prompt_path().expect("a system folder").to_string_lossy().into_owned(),
            raw_arguments: vec![r#"/v:off /s /k ""C:\Tools\a&b (c)\rg.exe"""#.to_string()],
            flags: CREATE_NEW_CONSOLE,
            streams: [Io::Console; 3],
            elevated: false,
        }]
    );

    // The same path as an application: the shell's open, no console.
    let before = built.platform.calls().len();
    let real = temp.path().join("rg.exe");
    std::fs::write(&real, b"x").expect("a file to open");
    let real = real.to_string_lossy().into_owned();
    assert!(run(&built, "flashrail.launch", &tool("app", &real)).is_ok());
    assert_eq!(
        built.platform.calls()[before..],
        [PlatformCall::Open { target: real, with: None }]
    );

    // A percent sign cannot be written into the line: refused, and nothing is started.
    let before = built.platform.calls().len();
    let refused = run(&built, "flashrail.launch", &tool("cli", r"C:\Tools\100%\rg.exe"))
        .expect_err("the path is refused");
    assert!(refused.starts_with("rg was not started: its path holds a quote or a percent sign"), "{refused}");
    assert_eq!(built.platform.calls().len(), before, "a refused start made no call");
}

/// A file is looked up by its SHA-256 alone.
#[test]
fn look_up_file() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let file = temp.path().join("hello.txt");
    std::fs::write(&file, b"hello").expect("the file is written");

    run(
        &built,
        "flashrail.file.lookUp",
        &Object {
            kind: ObjectKind::File,
            id: "hello".into(),
            target: file.to_string_lossy().into_owned(),
            title: "hello.txt".into(),
            mode: "test".into(),
            address: None,
            program: None,
        },
    )
    .expect("the look-up opens");

    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: "https://www.virustotal.com/gui/file/2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824".into(),
            with: None
        }]
    );
}
