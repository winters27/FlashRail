//! The root list's order (SECTION-CS-SORT, D257 to D267): what `registry::search_root` lists for
//! a typed query, and in which order.
//!
//! The rules are points per typed letter (`root_match`), then found by, kind, the title's own
//! points, usage and A to Z. The full-order cases at the end hold the eight captured Raycast
//! queries over this PC's rows, read from `tests/fixtures/root_order.json`, which
//! `cs-sort-model.py --write-fixture` writes (CS1 M2).

use crate::registry::{self, Alias, Aliases, CommandRecord, Excluded, Frecency, RankedCommand};

const NOW: i64 = 1_756_000_000;

fn row(id: &str, title: &str, mode: &str, category: &str) -> CommandRecord {
    CommandRecord {
        id: id.to_string(),
        extension: id.split(':').next().unwrap_or(id).to_string(),
        extension_title: category.to_string(),
        command: id.to_string(),
        title: title.to_string(),
        subtitle: String::new(),
        description: String::new(),
        mode: mode.to_string(),
        entrypoint: id.to_string(),
        keywords: Vec::new(),
        icon: None,
        toggle: None,
        panel: None,
        preferences: serde_json::Value::Null,
        manifest: None,
    }
}

fn app(title: &str) -> CommandRecord {
    row(&format!("app:{title}"), title, "app", "Application")
}

fn command(title: &str) -> CommandRecord {
    row(&format!("flashrail:{title}"), title, "builtin", "Flashrail")
}

fn setting(title: &str, category: &str, area: &str) -> CommandRecord {
    let mut row = row(
        &format!("setting:{category}:{title}"),
        title,
        "setting",
        category,
    );
    row.subtitle = area.to_string();
    row
}

fn with_keywords(mut row: CommandRecord, keywords: &[&str]) -> CommandRecord {
    row.keywords = keywords.iter().map(|k| k.to_string()).collect();
    row
}

fn ranked(
    rows: &[CommandRecord],
    query: &str,
    frecency: &Frecency,
    aliases: &Aliases,
    off: Excluded<'_>,
    pinned: &[String],
) -> Vec<RankedCommand> {
    registry::search_root(rows, query, frecency, aliases, NOW, 5000, off, pinned)
}

/// The titles the root list shows for `query`, in order.
fn root(rows: &[CommandRecord], query: &str) -> Vec<String> {
    ranked(
        rows,
        query,
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect()
}

fn titles(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// `rows` in an order of their own: what a sort is handed must not decide what it answers.
fn shuffled(mut rows: Vec<CommandRecord>, seed: u64) -> Vec<CommandRecord> {
    let mut state = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
    for at in (1..rows.len()).rev() {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        rows.swap(at, (state >> 33) as usize % (at + 1));
    }
    rows
}

// ------------------------------------------------------------------ points and order (5.1)

#[test]
fn a_title_that_starts_with_it_beats_a_later_word_whatever_the_kind() {
    let rows = vec![
        app("7-Zip File Manager"),
        setting(
            "File system privacy settings",
            "Windows Settings",
            "Privacy & Security",
        ),
    ];
    assert_eq!(
        root(&rows, "f"),
        titles(&["File system privacy settings", "7-Zip File Manager"])
    );
}

#[test]
fn initials_from_the_first_letter_tie_a_title_that_starts_with_it() {
    let rows = vec![
        command("Clipboard History"),
        command("AI Chat"),
        command("Change Tone"),
        command("Center Third"),
    ];
    assert_eq!(
        root(&rows, "ch"),
        titles(&["Change Tone", "Clipboard History", "AI Chat"])
    );
}

#[test]
fn a_scattered_start_ties_a_later_word() {
    let rows = vec![
        app("Steps Recorder"),
        app("SageThumbs Online"),
        app("Component Services"),
    ];
    assert_eq!(
        root(&rows, "se"),
        titles(&["Component Services", "SageThumbs Online", "Steps Recorder"])
    );
}

#[test]
fn a_hump_counts_twice() {
    let rows = vec![
        app("Developer PowerShell for VS 2022"),
        setting("Personalization", "Windows Settings", "Personalization"),
        app("PowerShell 7 (x64)"),
        app("PowerShell 7"),
    ];
    assert_eq!(
        root(&rows, "pers"),
        titles(&[
            "PowerShell 7",
            "PowerShell 7 (x64)",
            "Personalization",
            "Developer PowerShell for VS 2022"
        ])
    );
}

#[test]
fn a_whole_word_beats_a_title_that_starts_with_it() {
    let rows = vec![app("Windows Backup"), app("Move Window")];
    assert_eq!(
        root(&rows, "window"),
        titles(&["Move Window", "Windows Backup"])
    );
}

#[test]
fn exact_then_first_word_then_later_word() {
    let rows = shuffled(
        [
            "Barcode Reader",
            "Encoder",
            "Codec Pack",
            "Find Bugs in Code",
            "Code Insiders",
            "Code",
            "My Codec",
        ]
        .iter()
        .map(|title| app(title))
        .collect(),
        7,
    );
    assert_eq!(
        root(&rows, "code"),
        titles(&[
            "Code",
            "Code Insiders",
            "Find Bugs in Code",
            "Codec Pack",
            "My Codec",
            "Barcode Reader",
            "Encoder"
        ])
    );
}

#[test]
fn a_row_keeps_its_best_points_once_listed() {
    // Listed through "screen" (a word start), scored by its best reading: S then "e" in "details".
    let rows = vec![
        setting(
            "Show account details on sign-in screen",
            "Windows Settings",
            "Accounts",
        ),
        setting("Mouse", "Windows Settings", "Bluetooth & devices"),
    ];
    let found = ranked(
        &rows,
        "se",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    );
    assert_eq!(
        found[0].command.title,
        "Show account details on sign-in screen"
    );
    assert_eq!(
        found[0].class,
        registry::MatchClass::TitleWordStarts,
        "2 points: above the line"
    );
}

#[test]
fn applications_then_commands_then_windows_then_settings_then_flashrails_own_then_path_tools() {
    let rows = shuffled(
        vec![
            row("exe:fax", "Fax", "exe", "Command Line"),
            row(
                "flashrail-setting:fax",
                "Fax",
                "flashrail-setting",
                "General",
            ),
            setting("Fax", "Control Panel", ""),
            row("window:1", "Fax", "window", "Fax Viewer"),
            command("Fax"),
            app("Fax"),
        ],
        3,
    );
    let modes: Vec<String> = ranked(
        &rows,
        "fax",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.mode)
    .collect();
    assert_eq!(
        modes,
        titles(&[
            "app",
            "builtin",
            "window",
            "setting",
            "flashrail-setting",
            "exe"
        ])
    );
}

#[test]
fn an_open_window_sits_between_commands_and_settings() {
    let rows = vec![
        setting("Notes settings", "Windows Settings", "Apps"),
        row("window:9", "Notes - Today", "window", "Notepad"),
        command("Notes Today"),
    ];
    assert_eq!(
        root(&rows, "notes"),
        titles(&["Notes Today", "Notes - Today", "Notes settings"])
    );
}

#[test]
fn a_level_beats_a_kind() {
    let rows = vec![app("My Fax"), setting("Fax", "Control Panel", "")];
    assert_eq!(root(&rows, "fax"), titles(&["Fax", "My Fax"]));
}

#[test]
fn a_kind_beats_usage() {
    let rows = vec![
        setting("Fax settings", "Windows Settings", ""),
        app("Fax Viewer"),
    ];
    let mut frecency = Frecency::default();
    for _ in 0..20 {
        frecency.record("setting:Windows Settings:Fax settings", NOW - 60);
    }
    let found: Vec<String> = ranked(
        &rows,
        "fax",
        &frecency,
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(found, titles(&["Fax Viewer", "Fax settings"]));
}

#[test]
fn usage_beats_the_alphabet() {
    let rows = vec![app("Fax Alpha"), app("Fax Beta")];
    let mut frecency = Frecency::default();
    frecency.record("app:Fax Beta", NOW - 60);
    let found: Vec<String> = ranked(
        &rows,
        "fax",
        &frecency,
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(found, titles(&["Fax Beta", "Fax Alpha"]));
}

#[test]
fn a_name_sits_just_under_the_titles_with_its_points() {
    let rows = vec![
        app("7-Zip File Manager"),
        row("ext:copy", "Copy What It Is", "view", "File Tools"),
        app("Frame Fang"),
    ];
    assert_eq!(
        root(&rows, "f"),
        titles(&["Frame Fang", "Copy What It Is", "7-Zip File Manager"])
    );
}

#[test]
fn a_title_that_also_matches_leads_the_name_rows() {
    let rows = vec![
        row("ext:look", "Quick Look", "view", "File Search"),
        row("ext:files", "Search Files", "view", "File Search"),
    ];
    assert_eq!(root(&rows, "f"), titles(&["Search Files", "Quick Look"]));
}

#[test]
fn ties_go_a_to_z_ignoring_case_and_accents() {
    let rows = shuffled(
        vec![app("File Explorer"), app("ffmpeg"), app("FanControl")],
        11,
    );
    assert_eq!(
        root(&rows, "f"),
        titles(&["FanControl", "ffmpeg", "File Explorer"])
    );
    let rows = vec![app("Zoom Editor"), app("\u{c9}diteur Editor")];
    assert_eq!(
        root(&rows, "editor"),
        titles(&["\u{c9}diteur Editor", "Zoom Editor"])
    );
}

#[test]
fn digits_compare_as_numbers() {
    let rows = vec![command("Move to Desktop 10"), command("Move to Desktop 9")];
    assert_eq!(
        root(&rows, "mo"),
        titles(&["Move to Desktop 9", "Move to Desktop 10"])
    );
}

#[test]
fn identical_titles_put_windows_settings_before_control_panel() {
    let mut panel = setting("Fonts", "Control Panel", "");
    panel.id = "setting:a-control-panel".to_string();
    let mut page = setting("Fonts", "Windows Settings", "Personalization");
    page.id = "setting:z-ms-settings:fonts".to_string();
    let found: Vec<String> = ranked(
        &[panel, page],
        "fonts",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.extension_title)
    .collect();
    assert_eq!(found, titles(&["Windows Settings", "Control Panel"]));
}

#[test]
fn the_order_is_total() {
    let mut rows = vec![
        app("Fax"),
        app("Fax"),
        setting("Fax", "Control Panel", ""),
        setting("Fax", "Windows Settings", ""),
        command("Fax tools"),
        row("ext:fax", "Send", "view", "Fax"),
    ];
    rows[1].id = "app:Fax-2".to_string();
    let first: Vec<String> = ranked(
        &rows,
        "fax",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.id)
    .collect();
    for seed in 0..200 {
        let again: Vec<String> = ranked(
            &shuffled(rows.clone(), seed),
            "fax",
            &Frecency::default(),
            &Aliases::default(),
            Excluded::none(),
            &[],
        )
        .into_iter()
        .map(|hit| hit.command.id)
        .collect();
        assert_eq!(again, first, "shuffle {seed} ordered the rows otherwise");
    }
}

#[test]
fn the_empty_list_uses_the_a_to_z_chain() {
    let rows = vec![app("Zoom"), app("ffmpeg"), app("Blender")];
    assert_eq!(root(&rows, ""), titles(&["Blender", "ffmpeg", "Zoom"]));
}

// ------------------------------------------------------------------ CS1 C1, M1 and D267

#[test]
fn a_short_word_inside_a_sentence_does_not_bury_an_application() {
    let rows = vec![
        setting("Add a device", "Windows Settings", ""),
        app("Audacity"),
    ];
    assert_eq!(root(&rows, "a"), titles(&["Audacity", "Add a device"]));
    let rows = vec![
        setting("Turn on dark mode for apps", "Windows Settings", ""),
        app("OneDrive"),
    ];
    assert_eq!(
        root(&rows, "on"),
        titles(&["OneDrive", "Turn on dark mode for apps"])
    );
}

#[test]
fn a_shortened_first_word_still_reaches_its_phrase() {
    let rows = vec![
        setting("Windows Update", "Windows Settings", "Windows Update"),
        setting("Desktop settings", "Windows Settings", ""),
        setting("Delete stuff", "Windows Settings", ""),
    ];
    assert_eq!(root(&rows, "win upd"), titles(&["Windows Update"]));
    assert_eq!(
        root(&rows, "de s"),
        titles(&["Delete stuff", "Desktop settings"])
    );
}

/// D267 a, Brandon's "Switch first": a switch that holds the typed word leads every page that
/// holds it, one named it included.
#[test]
fn a_switch_leads_the_pages_that_hold_its_word() {
    let mut switch = row(
        "flashrail:system.radio:wifi",
        "Turn Wi-Fi Off",
        "system",
        "System",
    );
    switch.entrypoint = format!("{}wifi", crate::actions::RADIO);
    let mut bluetooth = row(
        "flashrail:system.radio:bt",
        "Turn Bluetooth Off",
        "system",
        "System",
    );
    bluetooth.entrypoint = format!("{}bluetooth", crate::actions::RADIO);
    let rows = vec![
        setting("Wi-Fi", "Windows Settings", "Network & Internet"),
        setting("Wi-Fi settings", "Windows Settings", "Network & Internet"),
        switch,
        setting(
            "Bluetooth Devices",
            "Windows Settings",
            "Bluetooth & devices",
        ),
        bluetooth,
    ];
    assert_eq!(root(&rows, "wifi")[0], "Turn Wi-Fi Off");
    assert_eq!(root(&rows, "wi-fi")[0], "Turn Wi-Fi Off");
    assert_eq!(root(&rows, "bluetooth")[0], "Turn Bluetooth Off");
}

/// D267 b, Brandon's "Commands first": an extension's commands lead the program they are about
/// at equal points, and only that program.
#[test]
fn an_extensions_commands_lead_the_program_they_are_about() {
    let rows = vec![
        app("LocalSend"),
        row("ext:receive", "Receive", "view", "LocalSend"),
        row("ext:send", "Send Files", "view", "LocalSend"),
        app("Local Security Policy"),
    ];
    let mut frecency = Frecency::default();
    for _ in 0..30 {
        frecency.record("app:LocalSend", NOW - 60);
    }
    let found: Vec<String> = ranked(
        &rows,
        "localsend",
        &frecency,
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(found, titles(&["Receive", "Send Files", "LocalSend"]));
    // "Local" is a whole first word of the policy's title and only the start of LocalSend's, so
    // the policy leads; the commands still lead the program they are about.
    assert_eq!(
        root(&rows, "local"),
        titles(&[
            "Local Security Policy",
            "Receive",
            "Send Files",
            "LocalSend"
        ])
    );
}

/// D267 c, Brandon's "Keep, labeled Game": a game is found by its category typed in full, below
/// every name match, and by nothing shorter.
#[test]
fn a_game_is_listed_for_its_category_in_full() {
    let rows = vec![
        row("game:enshrouded", "Enshrouded", "app", "Game"),
        app("Xbox Game Bar"),
    ];
    let found = ranked(
        &rows,
        "game",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    );
    let order: Vec<&str> = found.iter().map(|hit| hit.command.title.as_str()).collect();
    assert_eq!(order, ["Xbox Game Bar", "Enshrouded"]);
    assert!(
        !registry::is_strong(found[1].class),
        "a game by its category is below the line"
    );
    assert_eq!(root(&rows, "gam"), titles(&["Xbox Game Bar"]));
}

// ------------------------------------------------------------------ search_excluding's duties (CS1 M3)

#[test]
fn a_hidden_row_and_an_excluded_term_stay_out_of_the_root() {
    let rows = vec![app("Notepad"), app("Notepad++"), app("Notes")];
    let hidden = ["app:Notepad".to_string()];
    let terms = ["notes".to_string()];
    let off = Excluded {
        terms: &terms,
        ids: &hidden,
    };
    for query in ["", "no"] {
        let found: Vec<String> = ranked(
            &rows,
            query,
            &Frecency::default(),
            &Aliases::default(),
            off,
            &[],
        )
        .into_iter()
        .map(|hit| hit.command.title)
        .collect();
        assert_eq!(found, titles(&["Notepad++"]), "for {query:?}");
    }
}

#[test]
fn pins_lead_the_empty_root_query_and_no_typed_one() {
    let rows = vec![app("Blender"), app("Zoom"), app("Calculator")];
    let pinned = ["app:Zoom".to_string()];
    let empty: Vec<String> = ranked(
        &rows,
        "",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &pinned,
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(empty, titles(&["Zoom", "Blender", "Calculator"]));
    let typed: Vec<String> = ranked(
        &rows,
        "c",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &pinned,
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(typed, titles(&["Calculator"]));
}

// ------------------------------------------------------------------ listing (5.2)

#[test]
fn a_category_never_matches_alone() {
    let rows = vec![
        command("Open Settings"),
        row("app:x", "Something", "app", "Application"),
        setting("Proxy", "Windows Settings", "Network & Internet"),
    ];
    assert!(root(&rows, "flashrail").is_empty());
    assert!(root(&rows, "application").is_empty());
    assert!(
        root(&rows, "network").is_empty(),
        "an area by itself lists nothing"
    );
}

#[test]
fn an_uncategorized_snippet_is_not_found_by_snippets() {
    let mut loose = row("snippet:1", "Signature", "snippet", "Snippets");
    loose.keywords = vec![";sig".into(), "Kind regards".into(), String::new()];
    let mut filed = row("snippet:2", "Address", "snippet", "Work Snippets");
    filed.keywords = vec![
        ";adr".into(),
        "1 Main Street".into(),
        "Work Snippets".into(),
    ];
    assert_eq!(
        root(&[loose.clone(), filed.clone()], "snippets"),
        titles(&["Address"])
    );
    assert_eq!(root(&[loose, filed], "work"), titles(&["Address"]));
}

#[test]
fn one_letter_lists_only_word_starts() {
    let rows = vec![app("Microsoft Store"), app("Notepad"), app("Firefox")];
    assert_eq!(root(&rows, "f"), titles(&["Firefox"]));
}

#[test]
fn two_letters_reach_inside_a_word_below_every_word_start() {
    let rows = vec![
        app("Cider"),
        app("Node.js"),
        app("Apple Devices"),
        setting("Date And Time", "Control Panel", ""),
    ];
    assert_eq!(
        root(&rows, "de"),
        titles(&["Apple Devices", "Date And Time", "Cider", "Node.js"])
    );
}

#[test]
fn a_run_inside_a_word_sits_below_every_word_start() {
    let rows = vec![app("Notepad"), app("Pad Thai Timer")];
    assert_eq!(root(&rows, "pad"), titles(&["Pad Thai Timer", "Notepad"]));
}

#[test]
fn the_title_before_a_keyword_inside_a_kind() {
    let rows = vec![
        with_keywords(command("Volume Mixer"), &["levels"]),
        command("Level Meter"),
    ];
    let mut frecency = Frecency::default();
    for _ in 0..10 {
        frecency.record("flashrail:Volume Mixer", NOW - 60);
    }
    let found: Vec<String> = ranked(
        &rows,
        "lev",
        &frecency,
        &Aliases::default(),
        Excluded::none(),
        &[],
    )
    .into_iter()
    .map(|hit| hit.command.title)
    .collect();
    assert_eq!(found, titles(&["Level Meter", "Volume Mixer"]));
}

#[test]
fn a_keyword_counts_only_from_its_start_with_three_letters() {
    let half = with_keywords(command("Volume 50%"), &["half"]);
    let afk = with_keywords(command("Lock Screen"), &["afk"]);
    let rows = vec![half, afk];
    assert_eq!(root(&rows, "hal"), titles(&["Volume 50%"]));
    assert!(root(&rows, "ha").is_empty());
    assert!(root(&rows, "alf").is_empty());
    assert_eq!(root(&rows, "afk"), titles(&["Lock Screen"]));
    let rows = vec![with_keywords(command("Mixer"), &["volume mixer"])];
    assert!(root(&rows, "vm").is_empty(), "no initials of a keyword");
    assert_eq!(root(&rows, "vol"), titles(&["Mixer"]));
}

#[test]
fn mail_does_not_reach_email() {
    let rows = vec![with_keywords(command("Messages"), &["email"])];
    assert!(root(&rows, "mail").is_empty());
    assert_eq!(root(&rows, "email"), titles(&["Messages"]));
}

#[test]
fn a_phrase_in_the_title_beats_one_through_keywords() {
    let rows = vec![
        with_keywords(
            setting("Check for updates", "Windows Settings", "Windows Update"),
            &["security"],
        ),
        setting(
            "Set up enhanced sign-in security for this device",
            "Windows Settings",
            "Accounts",
        ),
    ];
    assert_eq!(
        root(&rows, "security for"),
        titles(&[
            "Set up enhanced sign-in security for this device",
            "Check for updates"
        ])
    );
}

#[test]
fn an_unbroken_phrase_leads() {
    let rows = vec![
        setting("Change system sounds", "Control Panel", ""),
        setting("Change screen saver", "Control Panel", ""),
    ];
    assert_eq!(root(&rows, "change s")[0], "Change screen saver");
}

#[test]
fn one_letter_words_reach_no_keyword() {
    let rows = vec![
        with_keywords(command("Lock"), &["screen saver"]),
        setting("Screen saver", "Control Panel", ""),
    ];
    assert_eq!(root(&rows, "s s"), titles(&["Screen saver"]));
}

#[test]
fn two_declared_keywords_still_reach_a_row() {
    let mut speakers = with_keywords(
        row(
            "flashrail:system.audio.output:speakers",
            "Speakers",
            "system",
            "System",
        ),
        &["audio", "sound", "output"],
    );
    speakers.entrypoint = format!("{}speakers", crate::actions::AUDIO_OUTPUT);
    let rows = vec![
        speakers,
        setting("Audio output volume control", "Windows Settings", "System"),
    ];
    assert_eq!(
        root(&rows, "audio output"),
        titles(&["Audio output volume control", "Speakers"])
    );
}

#[test]
fn the_area_still_counts_inside_a_phrase() {
    let rows = vec![setting("Proxy", "Windows Settings", "Network & Internet")];
    assert_eq!(root(&rows, "network proxy"), titles(&["Proxy"]));
}

#[test]
fn a_path_is_not_an_area() {
    let mut tool = row("exe:rg", "rg", "exe", "Command Line");
    tool.subtitle = r"C:\Program Files\ripgrep\rg.exe".to_string();
    assert!(root(&[tool], "program files").is_empty());
}

#[test]
fn a_phrase_from_the_body_still_finds_the_snippet() {
    let snippet = crate::snippets::store::Snippet {
        id: "s1".into(),
        name: "Reply".into(),
        keyword: ";re".into(),
        content: "Thanks for getting in touch, I will look at it today.".into(),
        ..Default::default()
    };
    let rows = vec![registry::snippet_record(&snippet)];
    assert_eq!(root(&rows, "getting in touch"), titles(&["Reply"]));
    assert!(
        root(&rows, "etting").is_empty(),
        "inside a word of prose lists nothing"
    );
}

#[test]
fn a_plain_word_still_finds_a_tagged_row() {
    let snippet = crate::snippets::store::Snippet {
        id: "s2".into(),
        name: "Standup".into(),
        keyword: ";sig".into(),
        content: "Yesterday, today".into(),
        tags: vec!["work".into()],
        ..Default::default()
    };
    let rows = vec![registry::snippet_record(&snippet)];
    assert_eq!(root(&rows, "work"), titles(&["Standup"]));
    assert_eq!(root(&rows, "sig"), titles(&["Standup"]));
    let points = crate::root_match::root_points(
        &crate::root_match::Needle::new("win"),
        "Backup and Restore (Windows 7)",
        &mut crate::root_match::Scratch::default(),
    );
    assert_eq!(points, Some(3), "an opening bracket begins a word");
}

#[test]
fn a_cjk_word_inside_a_title_is_found_with_two_characters() {
    let rows = vec![app("\u{7f51}\u{6613}\u{4e91}\u{97f3}\u{4e50}")];
    assert_eq!(root(&rows, "\u{97f3}\u{4e50}").len(), 1);
}

#[test]
fn an_alias_counts_only_in_full() {
    let rows = vec![app("Spotify"), app("Music Maker")];
    let aliases = Aliases::new(&[Alias {
        alias: "music".into(),
        command: "app:Spotify".into(),
    }]);
    let first = |query: &str| {
        ranked(
            &rows,
            query,
            &Frecency::default(),
            &aliases,
            Excluded::none(),
            &[],
        )
        .first()
        .map(|hit| hit.command.title.clone())
    };
    assert_eq!(first("music").as_deref(), Some("Spotify"));
    assert_eq!(first("musi").as_deref(), Some("Music Maker"));
}

#[test]
fn an_alias_beats_a_learned_application_of_an_earlier_kind() {
    let rows = vec![app("Steam"), command("Steam Tools")];
    let aliases = Aliases::new(&[Alias {
        alias: "steam".into(),
        command: "flashrail:Steam Tools".into(),
    }]);
    let mut frecency = Frecency::default();
    for _ in 0..5 {
        frecency.record_query("steam", "app:Steam", NOW);
    }
    let found = ranked(&rows, "steam", &frecency, &aliases, Excluded::none(), &[]);
    assert_eq!(found[0].command.title, "Steam Tools");
    assert_eq!(found[1].class, registry::MatchClass::Learned);
}

#[test]
fn a_pick_teaches_the_prefixes_of_its_query() {
    let rows = vec![app("Notepad"), app("Notepad++")];
    let mut frecency = Frecency::default();
    for _ in 0..2 {
        frecency.record_query("notepad", "app:Notepad++", NOW);
    }
    let first = |query: &str| {
        ranked(
            &rows,
            query,
            &frecency,
            &Aliases::default(),
            Excluded::none(),
            &[],
        )[0]
        .command
        .title
        .clone()
    };
    assert_eq!(first("notepad"), "Notepad++");
    assert_eq!(
        first("no"),
        "Notepad++",
        "a prefix of the query it was picked for"
    );
}

#[test]
fn a_pick_learned_before_c_s_still_leads() {
    // Learned under the old matcher, which found "mail" inside the keyword "email"; the root's
    // own rules list nothing for it, and the pick still leads.
    let rows = vec![
        with_keywords(command("Messages"), &["email"]),
        command("Mailbox"),
    ];
    let mut frecency = Frecency::default();
    for _ in 0..3 {
        frecency.record_query("mail", "flashrail:Messages", NOW);
    }
    let found = ranked(
        &rows,
        "mail",
        &frecency,
        &Aliases::default(),
        Excluded::none(),
        &[],
    );
    assert_eq!(found[0].command.title, "Messages");
    assert_eq!(found[0].class, registry::MatchClass::Learned);
}

#[test]
fn path_tools_follow_every_kind_in_their_level() {
    let rows = vec![
        row("exe:fd", "fd", "exe", "Command Line"),
        row(
            "flashrail-setting:fd",
            "Fd keys",
            "flashrail-setting",
            "General",
        ),
        app("Fd Viewer"),
    ];
    assert_eq!(root(&rows, "fd"), titles(&["fd", "Fd Viewer", "Fd keys"]));
}

#[test]
fn a_typo_is_listed_last() {
    let rows = vec![app("Google Chrome"), app("Chorus")];
    let found = ranked(
        &rows,
        "chorme",
        &Frecency::default(),
        &Aliases::default(),
        Excluded::none(),
        &[],
    );
    let order: Vec<&str> = found.iter().map(|hit| hit.command.title.as_str()).collect();
    assert_eq!(order, ["Google Chrome"]);
    assert_eq!(found[0].class, registry::MatchClass::TitleTypo);
}

/// The other callers keep today's matcher (SECTION-CS-SORT 2.10): `ta` still reaches the emoji
/// whose keyword is "tada" through `search_excluding`, which the root's rules would not list.
#[test]
fn ta_still_reaches_tada_outside_the_root() {
    let rows = vec![with_keywords(
        row("emoji:tada", "party popper", "emoji", "Activities"),
        &["tada"],
    )];
    let elsewhere = registry::search(&rows, "ada", &Frecency::default(), NOW, 20);
    assert_eq!(
        elsewhere.len(),
        1,
        "search_excluding reads a keyword anywhere"
    );
    assert!(
        root(&rows, "ada").is_empty(),
        "the root reads a keyword from its start"
    );
}

// ------------------------------------------------------------------ the captured queries (5.3)

#[derive(serde::Deserialize)]
struct Captured {
    corpus: Vec<(String, String, String, String, Vec<String>, String)>,
    expect: std::collections::HashMap<String, Vec<(String, String)>>,
}

/// The fixture, read for each case that asks (a few milliseconds; nothing is kept between cases).
fn captured() -> Captured {
    serde_json::from_str(include_str!("../../tests/fixtures/root_order.json"))
        .expect("tests/fixtures/root_order.json")
}

/// This PC's rows as the model holds them, as records: a switch (the snapshot keeps no
/// entrypoint) is told the model's way, by its title and keywords.
fn captured_rows() -> Vec<CommandRecord> {
    captured()
        .corpus
        .iter()
        .enumerate()
        .map(|(at, (title, _kind, mode, category, keywords, area))| {
            let mut record = row(&format!("{mode}:{at}"), title, mode, category);
            record.keywords = keywords.clone();
            record.subtitle = area.clone();
            let switch = mode == "system"
                && (title.starts_with("Turn ")
                    || title.starts_with("Toggle ")
                    || keywords.iter().any(|k| k == "output"));
            if switch {
                record.entrypoint = format!("{}{at}", crate::actions::AUDIO_OUTPUT);
            }
            record
        })
        .collect()
}

fn kind_of(mode: &str) -> &'static str {
    match mode {
        "app" => "app",
        "setting" => "setting",
        "flashrail-setting" => "flashrail-setting",
        _ => "command",
    }
}

/// The rows both lists hold for `query`, in the order `search_root` gives them.
fn both_held(query: &str, seed: u64) -> Vec<(String, String)> {
    let captured = captured();
    let expect = &captured.expect[query];
    let wanted: std::collections::HashSet<&(String, String)> = expect.iter().collect();
    let mut seen = std::collections::HashSet::new();
    root(&shuffled(captured_rows(), seed), query)
        .into_iter()
        .zip(
            ranked(
                &shuffled(captured_rows(), seed),
                query,
                &Frecency::default(),
                &Aliases::default(),
                Excluded::none(),
                &[],
            )
            .into_iter()
            .map(|hit| kind_of(&hit.command.mode).to_string()),
        )
        .filter(|pair| wanted.contains(pair) && seen.insert(pair.clone()))
        .collect()
}

fn keeps_raycasts_order(query: &str) {
    let found = both_held(query, 5);
    let captured = captured();
    let expect = &captured.expect[query];
    assert_eq!(found.len(), expect.len(), "{query}: rows both lists hold");
    for (at, (got, want)) in found.iter().zip(expect).enumerate() {
        assert_eq!(got, want, "{query}: row {at} of the rows both lists hold");
    }
}

#[test]
fn the_f_list_keeps_raycasts_order() {
    keeps_raycasts_order("f");
}

#[test]
fn the_de_list_keeps_raycasts_order() {
    keeps_raycasts_order("de");
}

#[test]
fn the_pow_list_keeps_raycasts_order() {
    keeps_raycasts_order("pow");
}

#[test]
fn the_se_list_keeps_raycasts_order() {
    keeps_raycasts_order("se");
}

#[test]
fn the_ch_list_keeps_raycasts_order() {
    keeps_raycasts_order("ch");
}

#[test]
fn the_pers_list_keeps_raycasts_order() {
    keeps_raycasts_order("pers");
}

#[test]
fn the_window_list_keeps_raycasts_order() {
    keeps_raycasts_order("window");
}

#[test]
fn the_code_list_keeps_raycasts_order() {
    keeps_raycasts_order("code");
}

#[test]
fn keyword_rows_stay_few_on_the_real_fixture() {
    let rows = captured_rows();
    let counts: Vec<(&str, usize)> = ["se", "f", "ch", "up", "set", "settings"]
        .into_iter()
        .map(|query| {
            let needle = crate::root_match::Needle::new(query);
            let mut scratch = crate::root_match::Scratch::default();
            let below = rows
                .iter()
                .filter(|row| {
                    registry::root_found(&needle, row, &mut scratch)
                        .is_some_and(|(_, by, _)| by == registry::FoundBy::Keyword)
                })
                .count();
            (query, below)
        })
        .collect();
    assert_eq!(
        counts,
        [
            ("se", 0),
            ("f", 0),
            ("ch", 0),
            ("up", 0),
            ("set", 29),
            ("settings", 6)
        ]
    );
}

#[test]
fn wifi_and_system_on_the_real_fixture() {
    let rows = captured_rows();
    let wifi = root(&rows, "wifi");
    assert_eq!(&wifi[..2], ["Turn Wi-Fi Off", "Wi-Fi settings"]);
    let last_title = wifi
        .iter()
        .rposition(|title| title.to_lowercase().replace('-', "").contains("wifi"))
        .expect("Wi-Fi titles");
    let airplane = wifi
        .iter()
        .position(|title| title == "Airplane mode settings")
        .expect("listed through a keyword");
    assert!(
        airplane > last_title,
        "a keyword row above a Wi-Fi title: {wifi:?}"
    );
    let system = root(&rows, "system");
    assert_eq!(system[0], "System");
    let information = system
        .iter()
        .position(|t| t == "System Information")
        .expect("listed");
    let volume = system
        .iter()
        .position(|t| t == "Volume Up")
        .expect("listed by its keyword");
    assert!(information < volume);
}
