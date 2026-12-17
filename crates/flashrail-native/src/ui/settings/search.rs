//! Panel directory, sidebar groups, typed row anchors, deep-link normalization,
//! and pure instant Settings Search ranking.

use flashrail_core::settings_index::Setting;

/// Sidebar categories grouping the 21 panels into calm, scannable sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SidebarGroup {
    /// Top essentials group: rendered with no header above General/Appearance.
    Essentials,
    Search,
    Productivity,
    AiAndVoice,
    Extend,
    System,
}

impl SidebarGroup {
    pub const ALL: [SidebarGroup; 6] = [
        SidebarGroup::Essentials,
        SidebarGroup::Search,
        SidebarGroup::Productivity,
        SidebarGroup::AiAndVoice,
        SidebarGroup::Extend,
        SidebarGroup::System,
    ];

    /// Heading displayed above the group, or `None` for the top essentials group.
    pub const fn label(self) -> Option<&'static str> {
        match self {
            SidebarGroup::Essentials => None,
            SidebarGroup::Search => Some("Search"),
            SidebarGroup::Productivity => Some("Productivity"),
            SidebarGroup::AiAndVoice => Some("AI & Voice"),
            SidebarGroup::Extend => Some("Extend"),
            SidebarGroup::System => Some("System"),
        }
    }
}

/// All 21 Settings panels, preserving every v0.4.8 panel ID for deep links,
/// `preferences_transfer::PANELS`, and `status::Trouble::section`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelId {
    General,
    Appearance,
    Shortcuts,
    Widgets,
    Sources,
    Files,
    WebSearch,
    Clipboard,
    Snippets,
    Quicklinks,
    Emoji,
    Screenshot,
    Ai,
    Dictation,
    Tts,
    Extensions,
    Scripts,
    Mcp,
    Automations,
    Advanced,
    About,
}

impl PanelId {
    /// Every panel in sidebar display order.
    pub const ALL: [PanelId; 21] = [
        // Essentials
        PanelId::General,
        PanelId::Appearance,
        PanelId::Shortcuts,
        PanelId::Widgets,
        // Search
        PanelId::Sources,
        PanelId::Files,
        PanelId::WebSearch,
        // Productivity
        PanelId::Clipboard,
        PanelId::Snippets,
        PanelId::Quicklinks,
        PanelId::Emoji,
        PanelId::Screenshot,
        // AI & Voice
        PanelId::Ai,
        PanelId::Dictation,
        PanelId::Tts,
        // Extend
        PanelId::Extensions,
        PanelId::Scripts,
        PanelId::Mcp,
        PanelId::Automations,
        // System
        PanelId::Advanced,
        PanelId::About,
    ];

    /// Canonical string ID matching `settings_index::PANELS`.
    pub const fn id(self) -> &'static str {
        match self {
            PanelId::General => "general",
            PanelId::Appearance => "appearance",
            PanelId::Shortcuts => "shortcuts",
            PanelId::Widgets => "widgets",
            PanelId::Sources => "sources",
            PanelId::Files => "files",
            PanelId::WebSearch => "websearch",
            PanelId::Clipboard => "clipboard",
            PanelId::Snippets => "snippets",
            PanelId::Quicklinks => "quicklinks",
            PanelId::Emoji => "emoji",
            PanelId::Screenshot => "screenshot",
            PanelId::Ai => "ai",
            PanelId::Dictation => "dictation",
            PanelId::Tts => "tts",
            PanelId::Extensions => "extensions",
            PanelId::Scripts => "scripts",
            PanelId::Mcp => "mcp",
            PanelId::Automations => "automations",
            PanelId::Advanced => "advanced",
            PanelId::About => "about",
        }
    }

    /// Human display title in the sidebar and panel header.
    pub const fn label(self) -> &'static str {
        match self {
            PanelId::General => "General",
            PanelId::Appearance => "Appearance",
            PanelId::Shortcuts => "Shortcuts",
            PanelId::Widgets => "Widgets",
            PanelId::Sources => "Applications",
            PanelId::Files => "File Search",
            PanelId::WebSearch => "Web",
            PanelId::Clipboard => "Clipboard History",
            PanelId::Snippets => "Snippets",
            PanelId::Quicklinks => "Quicklinks",
            PanelId::Emoji => "Emoji",
            PanelId::Screenshot => "Screenshots",
            PanelId::Ai => "AI Chat",
            PanelId::Dictation => "Dictation",
            PanelId::Tts => "Text to Speech",
            PanelId::Extensions => "Extensions",
            PanelId::Scripts => "Scripts",
            PanelId::Mcp => "MCP Servers",
            PanelId::Automations => "Automations",
            PanelId::Advanced => "Advanced",
            PanelId::About => "About",
        }
    }

    /// Short subtitle shown under the panel header.
    pub const fn blurb(self) -> &'static str {
        match self {
            PanelId::General => "Startup, summon keys, privacy, and backup",
            PanelId::Appearance => "Theme, smoked glass, lighting, font, and window size",
            PanelId::Shortcuts => "Hotkeys, navigation presets, action keys, and window layouts",
            PanelId::Widgets => "Clock, weather and your extensions' widgets in the launcher",
            PanelId::Sources => "Installed apps, WinGet tools, games, and custom folders",
            PanelId::Files => "Drives, folders, ignore rules, and match behavior",
            PanelId::WebSearch => {
                "Browser history, open tabs, fallback searches, and default browser"
            }
            PanelId::Clipboard => "History retention, image locking, and password protection",
            PanelId::Snippets => "Reusable text templates and keyword expansion",
            PanelId::Quicklinks => "Direct URL shortcuts with query placeholders",
            PanelId::Emoji => "Skin tone and default Enter action",
            PanelId::Screenshot => {
                "Capture, screen recording, folders, shortcuts, editor defaults, and sharing"
            }
            PanelId::Ai => "Providers, models, web search, and Windows Hello approval",
            PanelId::Dictation => "Trigger, microphone priority, speech engine, and transcripts",
            PanelId::Tts => "System, cloud, and offline Piper voices",
            PanelId::Extensions => "Store settings, installed extensions, permissions, and costs",
            PanelId::Scripts => "Script command folders, timeouts, and admin approvals",
            PanelId::Mcp => "Local tool servers surfaced in the Action Panel",
            PanelId::Automations => "Windows Task Scheduler triggers that run at zero idle cost",
            PanelId::Advanced => "Activity undo log, index browser, timings, and data folder",
            PanelId::About => "Version, live updater, credits, and license",
        }
    }

    /// Sidebar group this panel belongs to.
    pub const fn group(self) -> SidebarGroup {
        match self {
            PanelId::General | PanelId::Appearance | PanelId::Shortcuts | PanelId::Widgets => {
                SidebarGroup::Essentials
            }
            PanelId::Sources | PanelId::Files | PanelId::WebSearch => SidebarGroup::Search,
            PanelId::Clipboard
            | PanelId::Snippets
            | PanelId::Quicklinks
            | PanelId::Emoji
            | PanelId::Screenshot => SidebarGroup::Productivity,
            PanelId::Ai | PanelId::Dictation | PanelId::Tts => SidebarGroup::AiAndVoice,
            PanelId::Extensions | PanelId::Scripts | PanelId::Mcp | PanelId::Automations => {
                SidebarGroup::Extend
            }
            PanelId::Advanced | PanelId::About => SidebarGroup::System,
        }
    }

    /// Mark name in `flashrail_core::launcher::marks::Marks` (same as `id()`).
    pub const fn mark_name(self) -> &'static str {
        self.id()
    }

    /// Parses a panel ID or legacy deep-link route, returning the target panel
    /// and optional row anchor (normalizing `"history"` to Dictation Transcripts).
    pub fn resolve_deep_link(section: &str) -> Option<(PanelId, Option<RowAnchor>)> {
        let trimmed = section.trim().to_ascii_lowercase();
        if trimmed == "history" {
            return Some((PanelId::Dictation, Some(RowAnchor::DictationTranscripts)));
        }
        if trimmed == "layouts" || trimmed == "shortcuts:layouts" {
            return Some((PanelId::Shortcuts, Some(RowAnchor::ShortcutsCustomLayouts)));
        }
        if trimmed.starts_with("extensions:") {
            return Some((PanelId::Extensions, Some(RowAnchor::ExtensionsInstalled)));
        }
        if trimmed.starts_with("widgets:") {
            return Some((PanelId::Widgets, None));
        }
        if trimmed == flashrail_core::ai::catalog::SETTINGS_KEYS {
            return Some((PanelId::Ai, Some(RowAnchor::AiKey)));
        }
        if trimmed == flashrail_core::ai::catalog::SETTINGS_SPENDING {
            return Some((PanelId::Ai, Some(RowAnchor::AiSpending)));
        }
        if trimmed.starts_with(&flashrail_core::ai::catalog::settings_key("")) {
            return Some((PanelId::Ai, Some(RowAnchor::AiProvider)));
        }
        PanelId::ALL
            .into_iter()
            .find(|panel| panel.id() == trimmed)
            .map(|panel| (panel, None))
    }

    /// Looks up a panel by canonical ID string.
    pub fn from_id(id: &str) -> Option<PanelId> {
        Self::resolve_deep_link(id).map(|(panel, _)| panel)
    }
}

/// Typed anchor ID for every searchable setting row in `settings_index::SETTINGS`.
///
/// Every `Row` registers its painted Y offset under its `RowAnchor` so Settings
/// Search and deep links scroll directly to the exact row via
/// `ScrollHandle::set_offset` and pulse-highlight it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RowAnchor {
    // General
    GeneralOpenAtLogin,
    GeneralShowInTray,
    GeneralNotes,
    GeneralDismissOnBlur,
    GeneralStayOpen,
    GeneralSelectQuery,
    GeneralResetOnSummon,
    GeneralPrivateMode,
    GeneralWindowsKey,
    GeneralSummonHotkey,
    GeneralSwitcherHotkey,
    GeneralDoubleTap,
    GeneralExport,
    GeneralImport,

    // Appearance
    AppearanceTheme,
    AppearanceChroma,
    AppearanceFont,
    AppearanceBackdrop,
    AppearanceBackdropDepth,
    AppearanceGlassStrength,
    AppearanceVisualEffects,
    AppearanceWindowMode,
    AppearanceCompactFavorites,
    AppearanceVisibleRows,
    AppearanceWindowWidth,
    AppearanceSummonOn,

    // Shortcuts
    ShortcutsHyperKey,
    ShortcutsCustomLayouts,
    ShortcutsPutResultBack,
    ShortcutsExtraKeys,
    ShortcutsJumpByNumber,
    ShortcutsActionKeys,
    ShortcutsMovingAround,
    ShortcutsFromAnywhere,

    // Widgets
    WidgetsClock,
    WidgetsWorldClock,
    WidgetsWeather,
    WidgetsWeatherPlace,
    WidgetsWorldClockCities,
    WidgetsNowPlaying,

    // Sources (Applications)
    SourcesShortcuts,
    SourcesPackagedApps,
    SourcesAppPaths,
    SourcesInstalledPrograms,
    SourcesPathExecutables,
    SourcesWingetLinks,
    SourcesWindowsSettings,
    SourcesGames,
    SourcesFolders,

    // Files
    FilesEnabled,
    FilesMaxResults,
    FilesMatchPath,
    FilesMatchCase,
    FilesRegex,
    FilesFollowIgnoreRules,
    FilesSkipJunkFolders,
    FilesSkipHidden,
    FilesExcludedFolders,
    FilesRoots,
    FilesDrives,
    FilesOnlyIn,

    // Web Search
    WebSearchEnabled,
    WebSearchEngine,
    WebSearchCustomUrl,
    WebSearchBrowserPages,
    WebSearchBookmarks,
    WebSearchHistory,
    WebSearchOpenTabs,
    WebSearchTabsFirefox,
    WebSearchMaxResults,
    WebSearchFallbacks,
    WebSearchBrowser,

    // Clipboard
    ClipboardEnabled,
    ClipboardRetainDays,
    ClipboardMaxEntries,
    ClipboardSecrets,
    ClipboardKeepImages,
    ClipboardEncryptImages,
    ClipboardIgnoredApps,
    ClipboardClear,

    // Snippets
    SnippetsExpand,
    SnippetsAdd,
    SnippetsTransfer,

    // Quicklinks
    QuicklinksAdd,
    QuicklinksOpenWith,
    QuicklinksTransfer,

    // Emoji
    EmojiSkinTone,
    EmojiPrimary,
    EmojiLearning,

    // Screenshot
    ScreenshotHotkey,
    ScreenshotScreenHotkey,
    ScreenshotRecordHotkey,
    ScreenshotLastRegionHotkey,
    ScreenshotTextHotkey,
    ScreenshotQrHotkey,
    ScreenshotScrollHotkey,
    ScreenshotAfter,
    ScreenshotCloseAfterCopy,
    ScreenshotScrollAfter,
    ScreenshotClickWindow,
    ScreenshotResizableSelection,
    ScreenshotCaptureCursor,
    ScreenshotOutputFrame,
    ScreenshotConfirmOnClose,
    ScreenshotQrLinks,
    ScreenshotSwitchKey,
    ScreenshotRecordFormat,
    ScreenshotRecordFps,
    ScreenshotRecordQuality,
    ScreenshotRecordSound,
    ScreenshotRecordMic,
    ScreenshotRecordResolution,
    ScreenshotRecordCountdown,
    ScreenshotRecordShowClicks,
    ScreenshotRecordArea,
    ScreenshotRecordEncoder,
    ScreenshotRecordAudioKbps,
    ScreenshotRecordSeparateTracks,
    ScreenshotRecordCursor,
    ScreenshotRecordGifWidth,
    ScreenshotFolder,
    ScreenshotFileNames,
    ScreenshotRecordingsFolder,
    ScreenshotKeepRecent,
    ScreenshotTool,
    ScreenshotColour,
    ScreenshotStepFrom,
    ScreenshotStrokeWidth,
    ScreenshotUploadTo,
    ScreenshotImgurClientId,
    ScreenshotUploadAddress,
    ScreenshotUploadFormField,
    ScreenshotUploadJsonPath,

    // AI Chat
    AiProvider,
    AiModel,
    AiEffort,
    AiAddress,
    AiKey,
    AiSpending,
    AiInstructions,
    AiSearxng,
    AiWindowsHello,

    // Dictation
    DictationEnabled,
    DictationTrigger,
    DictationOutputMode,
    DictationSystemMic,
    DictationMicPriority,
    DictationMute,
    DictationLanguage,
    DictationKeys,
    DictationConfirmCancel,
    DictationCues,
    DictationKeepHistory,
    DictationRetainDays,
    DictationBackend,
    DictationApiKey,
    DictationCustomEndpoint,
    DictationCustomInstructions,
    DictationAppContext,
    DictationVocabulary,
    DictationSpeechModel,
    DictationKeepWarm,
    DictationTranscripts,
    DictationClearHistory,
    DictationStats,

    // Text to Speech
    TtsEngine,
    TtsVoice,
    TtsAddress,
    TtsKey,
    TtsModel,
    TtsOfflineVoices,

    // Extensions
    ExtensionsInstalled,
    ExtensionsPermissions,
    ExtensionsWindowsOnly,
    ExtensionsGithubToken,
    ExtensionsCheckUpdates,
    ExtensionsAutoUpdate,

    // Scripts
    ScriptsRun,
    ScriptsFolders,
    ScriptsTimeout,
    ScriptsElevated,

    // MCP Servers
    McpServers,
    McpActions,
    McpSlowStart,

    // Automations
    AutomationsTriggers,

    // Advanced
    AdvancedActivity,
    AdvancedIndexList,
    AdvancedHiddenEntries,
    AdvancedRebuildIndex,
    AdvancedUsageHistory,
    AdvancedDataFolder,
    AdvancedLog,
    AdvancedDetailedLog,
    AdvancedExportDiagnostics,

    // About
    AboutVersion,
    AboutUpdates,
    AboutLicence,
}

impl RowAnchor {
    /// Resolves a `(panel, title)` pair from `settings_index::SETTINGS` to its
    /// typed native `RowAnchor`.
    pub fn for_setting(panel: &str, title: &str) -> Option<RowAnchor> {
        use RowAnchor::*;
        Some(match (panel, title) {
            // General
            ("general", "Open at login") => GeneralOpenAtLogin,
            ("general", "Show in the system tray") => GeneralShowInTray,
            ("general", "Notes") => GeneralNotes,
            ("general", "Hide when it loses focus") => GeneralDismissOnBlur,
            ("general", "Stay open when an app takes over") => GeneralStayOpen,
            ("general", "Select the search text") => GeneralSelectQuery,
            ("general", "Return to the root list") => GeneralResetOnSummon,
            ("general", "Private mode") => GeneralPrivateMode,
            ("general", "Open Flashrail with the Windows key") => GeneralWindowsKey,
            ("general", "Summon hotkey") => GeneralSummonHotkey,
            ("general", "Window switcher hotkey") => GeneralSwitcherHotkey,
            ("general", "Open with a double-tap") => GeneralDoubleTap,
            ("general", "Export settings") => GeneralExport,
            ("general", "Import settings") => GeneralImport,

            // Appearance
            ("appearance", "Theme") => AppearanceTheme,
            ("appearance", "Chroma") => AppearanceChroma,
            ("appearance", "Interface font") => AppearanceFont,
            ("appearance", "Backdrop") => AppearanceBackdrop,
            ("appearance", "Backdrop depth") => AppearanceBackdropDepth,
            ("appearance", "Glass strength") => AppearanceGlassStrength,
            ("appearance", "Visual effects") => AppearanceVisualEffects,
            ("appearance", "Window mode") => AppearanceWindowMode,
            ("appearance", "Show favorites in compact mode") => AppearanceCompactFavorites,
            ("appearance", "Rows before scrolling") => AppearanceVisibleRows,
            ("appearance", "Window width") => AppearanceWindowWidth,
            ("appearance", "Where it appears") => AppearanceSummonOn,

            // Shortcuts
            ("shortcuts", "Hyper key") => ShortcutsHyperKey,
            ("shortcuts", "Custom layouts") => ShortcutsCustomLayouts,
            ("shortcuts", "Put the result back") => ShortcutsPutResultBack,
            ("shortcuts", "Extra keys") => ShortcutsExtraKeys,
            ("shortcuts", "Jump to a row by number") => ShortcutsJumpByNumber,
            ("shortcuts", "Action keys") => ShortcutsActionKeys,
            ("shortcuts", "Moving around") => ShortcutsMovingAround,
            ("shortcuts", "From anywhere") => ShortcutsFromAnywhere,

            // Widgets
            ("widgets", "Clock") => WidgetsClock,
            ("widgets", "World clock") => WidgetsWorldClock,
            ("widgets", "Weather") => WidgetsWeather,
            ("widgets", "Where the weather is for") => WidgetsWeatherPlace,
            ("widgets", "World clock cities") => WidgetsWorldClockCities,
            ("widgets", "Now playing") => WidgetsNowPlaying,

            // Sources
            ("sources", "Start Menu, Desktop and taskbar") => SourcesShortcuts,
            ("sources", "Store and packaged applications") => SourcesPackagedApps,
            ("sources", "Registered executables") => SourcesAppPaths,
            ("sources", "Installed programs") => SourcesInstalledPrograms,
            ("sources", "Executables on PATH") => SourcesPathExecutables,
            ("sources", "WinGet command-line tools") => SourcesWingetLinks,
            ("sources", "Windows settings pages") => SourcesWindowsSettings,
            ("sources", "Installed games") => SourcesGames,
            ("sources", "Folders of your own") => SourcesFolders,

            // Files
            ("files", "Search files") => FilesEnabled,
            ("files", "Maximum file results") => FilesMaxResults,
            ("files", "Match the whole path") => FilesMatchPath,
            ("files", "Match case") => FilesMatchCase,
            ("files", "Regular expression") => FilesRegex,
            ("files", "Follow .gitignore and .ignore rules") => FilesFollowIgnoreRules,
            ("files", "Skip common junk folders") => FilesSkipJunkFolders,
            ("files", "Skip hidden files and folders") => FilesSkipHidden,
            ("files", "Excluded folders") => FilesExcludedFolders,
            ("files", "Folders") => FilesRoots,
            ("files", "Drives") => FilesDrives,
            ("files", "Only show results in") => FilesOnlyIn,

            // Web Search
            ("websearch", "Offer to search the web") => WebSearchEnabled,
            ("websearch", "Engine") => WebSearchEngine,
            ("websearch", "Your own address") => WebSearchCustomUrl,
            ("websearch", "Search browser pages") => WebSearchBrowserPages,
            ("websearch", "Bookmarks") => WebSearchBookmarks,
            ("websearch", "History") => WebSearchHistory,
            ("websearch", "Open browser tabs") => WebSearchOpenTabs,
            ("websearch", "Include Firefox and browsers built on it") => WebSearchTabsFirefox,
            ("websearch", "Maximum browser results") => WebSearchMaxResults,
            ("websearch", "Search engines") => WebSearchFallbacks,
            ("websearch", "Browser for web searches") => WebSearchBrowser,

            // Clipboard
            ("clipboard", "Record what I copy") => ClipboardEnabled,
            ("clipboard", "Keep history for") => ClipboardRetainDays,
            ("clipboard", "Keep at most") => ClipboardMaxEntries,
            ("clipboard", "Things that look like passwords") => ClipboardSecrets,
            ("clipboard", "Keep images") => ClipboardKeepImages,
            ("clipboard", "Lock stored pictures") => ClipboardEncryptImages,
            ("clipboard", "Never record from") => ClipboardIgnoredApps,
            ("clipboard", "Clear clipboard history") => ClipboardClear,

            // Snippets
            ("snippets", "Expand keywords as I type") => SnippetsExpand,
            ("snippets", "Add a snippet") => SnippetsAdd,
            ("snippets", "Snippets as a file") => SnippetsTransfer,

            // Quicklinks
            ("quicklinks", "Add a quicklink") => QuicklinksAdd,
            ("quicklinks", "Open with") => QuicklinksOpenWith,
            ("quicklinks", "Quicklinks as a file") => QuicklinksTransfer,

            // Emoji
            ("emoji", "Skin tone") => EmojiSkinTone,
            ("emoji", "What Enter does") => EmojiPrimary,
            ("emoji", "Learning what you call things") => EmojiLearning,

            // Screenshot
            ("screenshot", "Screenshot hotkey") => ScreenshotHotkey,
            ("screenshot", "Whole screen hotkey") => ScreenshotScreenHotkey,
            ("screenshot", "Record screen hotkey") => ScreenshotRecordHotkey,
            ("screenshot", "Capture last region hotkey") => ScreenshotLastRegionHotkey,
            ("screenshot", "Extract text hotkey") => ScreenshotTextHotkey,
            ("screenshot", "Read QR code hotkey") => ScreenshotQrHotkey,
            ("screenshot", "Scrolling capture hotkey") => ScreenshotScrollHotkey,
            ("screenshot", "Open the editor after taking one") => ScreenshotAfter,
            ("screenshot", "Close the editor after copying") => ScreenshotCloseAfterCopy,
            ("screenshot", "After a scrolling capture") => ScreenshotScrollAfter,
            ("screenshot", "Click a window to take it") => ScreenshotClickWindow,
            ("screenshot", "Resize selection before editing") => ScreenshotResizableSelection,
            ("screenshot", "Include the mouse pointer") => ScreenshotCaptureCursor,
            ("screenshot", "Frame") => ScreenshotOutputFrame,
            ("screenshot", "Confirm before discarding") => ScreenshotConfirmOnClose,
            ("screenshot", "Links in QR codes") => ScreenshotQrLinks,
            ("screenshot", "Switch key") => ScreenshotSwitchKey,
            ("screenshot", "Record as") => ScreenshotRecordFormat,
            ("screenshot", "Frame rate") => ScreenshotRecordFps,
            ("screenshot", "Quality") => ScreenshotRecordQuality,
            ("screenshot", "Sound") => ScreenshotRecordSound,
            ("screenshot", "Microphone") => ScreenshotRecordMic,
            ("screenshot", "Resolution") => ScreenshotRecordResolution,
            ("screenshot", "Countdown") => ScreenshotRecordCountdown,
            ("screenshot", "Highlight clicks") => ScreenshotRecordShowClicks,
            ("screenshot", "Capture area") => ScreenshotRecordArea,
            ("screenshot", "Encoder") => ScreenshotRecordEncoder,
            ("screenshot", "Sound quality") => ScreenshotRecordAudioKbps,
            ("screenshot", "Separate tracks") => ScreenshotRecordSeparateTracks,
            ("screenshot", "Include cursor in recording") => ScreenshotRecordCursor,
            ("screenshot", "GIF width") => ScreenshotRecordGifWidth,
            ("screenshot", "Screenshots folder") => ScreenshotFolder,
            ("screenshot", "File names") => ScreenshotFileNames,
            ("screenshot", "Recordings folder") => ScreenshotRecordingsFolder,
            ("screenshot", "Keep the last 10 captures") => ScreenshotKeepRecent,
            ("screenshot", "Tool") => ScreenshotTool,
            ("screenshot", "Colour") => ScreenshotColour,
            ("screenshot", "Badges start at") => ScreenshotStepFrom,
            ("screenshot", "Stroke width") => ScreenshotStrokeWidth,
            ("screenshot", "Upload to") => ScreenshotUploadTo,
            ("screenshot", "Imgur client ID") => ScreenshotImgurClientId,
            ("screenshot", "Upload address") => ScreenshotUploadAddress,
            ("screenshot", "Form field") => ScreenshotUploadFormField,
            ("screenshot", "Where the link is") => ScreenshotUploadJsonPath,

            // AI
            ("ai", "Who answers") => AiProvider,
            ("ai", "Model") => AiModel,
            ("ai", "Effort" | "Effort for new chats") => AiEffort,
            ("ai", "Address") => AiAddress,
            ("ai", "Key") => AiKey,
            ("ai", "Spending") => AiSpending,
            ("ai", "Instructions") => AiInstructions,
            ("ai", "SearXNG address") => AiSearxng,
            ("ai", "Windows Hello to run a command or write a file") => AiWindowsHello,

            // Dictation
            ("dictation", "Dictation") => DictationEnabled,
            ("dictation", "Start dictating") => DictationTrigger,
            ("dictation", "What happens to the transcript") => DictationOutputMode,
            ("dictation", "Use the system default") => DictationSystemMic,
            ("dictation", "Priority order") => DictationMicPriority,
            ("dictation", "Mute everything else while recording") => DictationMute,
            ("dictation", "Language") => DictationLanguage,
            ("dictation", "Finish and cancel keys") => DictationKeys,
            ("dictation", "Ask before discarding") => DictationConfirmCancel,
            ("dictation", "Start and stop cues") => DictationCues,
            ("dictation", "Keep a history") => DictationKeepHistory,
            ("dictation", "Keep transcripts for") => DictationRetainDays,
            ("dictation", "Backend") => DictationBackend,
            ("dictation", "API key") => DictationApiKey,
            ("dictation", "Custom endpoint") => DictationCustomEndpoint,
            ("dictation", "Custom instructions") => DictationCustomInstructions,
            ("dictation", "Use the frontmost application") => DictationAppContext,
            ("dictation", "Vocabulary") => DictationVocabulary,
            ("dictation", "Speech model") => DictationSpeechModel,
            ("dictation", "Keep model warm") => DictationKeepWarm,
            ("dictation", "Transcripts") => DictationTranscripts,
            ("dictation", "Clear dictation history") => DictationClearHistory,
            ("dictation", "Dictation statistics") => DictationStats,

            // TTS
            ("tts", "Which voice reads") => TtsEngine,
            ("tts", "Voice") => TtsVoice,
            ("tts", "Address") => TtsAddress,
            ("tts", "Key") => TtsKey,
            ("tts", "Model") => TtsModel,
            ("tts", "Offline voices") => TtsOfflineVoices,

            // Extensions
            ("extensions", "Installed extensions") => ExtensionsInstalled,
            ("extensions", "What an extension is allowed to reach") => ExtensionsPermissions,
            ("extensions", "Only Windows extensions") => ExtensionsWindowsOnly,
            ("extensions", "GitHub token") => ExtensionsGithubToken,
            ("extensions", "Check for extension updates") => ExtensionsCheckUpdates,
            ("extensions", "Install extension updates automatically") => ExtensionsAutoUpdate,

            // Scripts
            ("scripts", "Run script commands") => ScriptsRun,
            ("scripts", "Folders scanned for scripts") => ScriptsFolders,
            ("scripts", "Stop a script after") => ScriptsTimeout,
            ("scripts", "Scripts allowed to run as administrator") => ScriptsElevated,

            // MCP
            ("mcp", "MCP servers") => McpServers,
            ("mcp", "Actions from a server") => McpActions,
            ("mcp", "Starting one takes a moment") => McpSlowStart,

            // Automations
            ("automations", "Triggers in Task Scheduler") => AutomationsTriggers,

            // Advanced
            ("advanced", "What Flashrail has done") => AdvancedActivity,
            ("advanced", "What Flashrail found") => AdvancedIndexList,
            ("advanced", "Hidden entries") => AdvancedHiddenEntries,
            ("advanced", "Rebuild the index") => AdvancedRebuildIndex,
            ("advanced", "Usage history") => AdvancedUsageHistory,
            ("advanced", "Data folder") => AdvancedDataFolder,
            ("advanced", "Log") => AdvancedLog,
            ("advanced", "Detailed logging") => AdvancedDetailedLog,
            ("advanced", "Export diagnostics") => AdvancedExportDiagnostics,

            // About
            ("about", "Version") => AboutVersion,
            ("about", "Updates") => AboutUpdates,
            ("about", "Licence" | "License") => AboutLicence,

            _ => return None,
        })
    }

    /// Which panel owns this anchor.
    pub const fn panel(self) -> PanelId {
        use RowAnchor::*;
        match self {
            GeneralOpenAtLogin
            | GeneralShowInTray
            | GeneralNotes
            | GeneralDismissOnBlur
            | GeneralStayOpen
            | GeneralSelectQuery
            | GeneralResetOnSummon
            | GeneralPrivateMode
            | GeneralWindowsKey
            | GeneralSummonHotkey
            | GeneralSwitcherHotkey
            | GeneralDoubleTap
            | GeneralExport
            | GeneralImport => PanelId::General,

            AppearanceTheme
            | AppearanceChroma
            | AppearanceFont
            | AppearanceBackdrop
            | AppearanceBackdropDepth
            | AppearanceGlassStrength
            | AppearanceVisualEffects
            | AppearanceWindowMode
            | AppearanceCompactFavorites
            | AppearanceVisibleRows
            | AppearanceWindowWidth
            | AppearanceSummonOn => PanelId::Appearance,

            ShortcutsHyperKey
            | ShortcutsCustomLayouts
            | ShortcutsPutResultBack
            | ShortcutsExtraKeys
            | ShortcutsJumpByNumber
            | ShortcutsActionKeys
            | ShortcutsMovingAround
            | ShortcutsFromAnywhere => PanelId::Shortcuts,

            WidgetsClock
            | WidgetsWorldClock
            | WidgetsWeather
            | WidgetsWeatherPlace
            | WidgetsWorldClockCities
            | WidgetsNowPlaying => PanelId::Widgets,

            SourcesShortcuts
            | SourcesPackagedApps
            | SourcesAppPaths
            | SourcesInstalledPrograms
            | SourcesPathExecutables
            | SourcesWingetLinks
            | SourcesWindowsSettings
            | SourcesGames
            | SourcesFolders => PanelId::Sources,

            FilesEnabled
            | FilesMaxResults
            | FilesMatchPath
            | FilesMatchCase
            | FilesRegex
            | FilesFollowIgnoreRules
            | FilesSkipJunkFolders
            | FilesSkipHidden
            | FilesExcludedFolders
            | FilesRoots
            | FilesDrives
            | FilesOnlyIn => PanelId::Files,

            WebSearchEnabled
            | WebSearchEngine
            | WebSearchCustomUrl
            | WebSearchBrowserPages
            | WebSearchBookmarks
            | WebSearchHistory
            | WebSearchOpenTabs
            | WebSearchTabsFirefox
            | WebSearchMaxResults
            | WebSearchFallbacks
            | WebSearchBrowser => PanelId::WebSearch,

            ClipboardEnabled
            | ClipboardRetainDays
            | ClipboardMaxEntries
            | ClipboardSecrets
            | ClipboardKeepImages
            | ClipboardEncryptImages
            | ClipboardIgnoredApps
            | ClipboardClear => PanelId::Clipboard,

            SnippetsExpand | SnippetsAdd | SnippetsTransfer => PanelId::Snippets,

            QuicklinksAdd | QuicklinksOpenWith | QuicklinksTransfer => PanelId::Quicklinks,

            EmojiSkinTone | EmojiPrimary | EmojiLearning => PanelId::Emoji,

            ScreenshotHotkey
            | ScreenshotScreenHotkey
            | ScreenshotRecordHotkey
            | ScreenshotLastRegionHotkey
            | ScreenshotTextHotkey
            | ScreenshotQrHotkey
            | ScreenshotScrollHotkey
            | ScreenshotAfter
            | ScreenshotCloseAfterCopy
            | ScreenshotScrollAfter
            | ScreenshotClickWindow
            | ScreenshotResizableSelection
            | ScreenshotCaptureCursor
            | ScreenshotOutputFrame
            | ScreenshotConfirmOnClose
            | ScreenshotQrLinks
            | ScreenshotSwitchKey
            | ScreenshotRecordFormat
            | ScreenshotRecordFps
            | ScreenshotRecordQuality
            | ScreenshotRecordSound
            | ScreenshotRecordMic
            | ScreenshotRecordResolution
            | ScreenshotRecordCountdown
            | ScreenshotRecordShowClicks
            | ScreenshotRecordArea
            | ScreenshotRecordEncoder
            | ScreenshotRecordAudioKbps
            | ScreenshotRecordSeparateTracks
            | ScreenshotRecordCursor
            | ScreenshotRecordGifWidth
            | ScreenshotFolder
            | ScreenshotFileNames
            | ScreenshotRecordingsFolder
            | ScreenshotKeepRecent
            | ScreenshotTool
            | ScreenshotColour
            | ScreenshotStepFrom
            | ScreenshotStrokeWidth
            | ScreenshotUploadTo
            | ScreenshotImgurClientId
            | ScreenshotUploadAddress
            | ScreenshotUploadFormField
            | ScreenshotUploadJsonPath => PanelId::Screenshot,

            AiProvider
            | AiModel
            | AiEffort
            | AiAddress
            | AiKey
            | AiSpending
            | AiInstructions
            | AiSearxng
            | AiWindowsHello => PanelId::Ai,

            DictationEnabled
            | DictationTrigger
            | DictationOutputMode
            | DictationSystemMic
            | DictationMicPriority
            | DictationMute
            | DictationLanguage
            | DictationKeys
            | DictationConfirmCancel
            | DictationCues
            | DictationKeepHistory
            | DictationRetainDays
            | DictationBackend
            | DictationApiKey
            | DictationCustomEndpoint
            | DictationCustomInstructions
            | DictationAppContext
            | DictationVocabulary
            | DictationSpeechModel
            | DictationKeepWarm
            | DictationTranscripts
            | DictationClearHistory
            | DictationStats => PanelId::Dictation,

            TtsEngine | TtsVoice | TtsAddress | TtsKey | TtsModel | TtsOfflineVoices => {
                PanelId::Tts
            }

            ExtensionsInstalled
            | ExtensionsPermissions
            | ExtensionsWindowsOnly
            | ExtensionsGithubToken
            | ExtensionsCheckUpdates
            | ExtensionsAutoUpdate => PanelId::Extensions,

            ScriptsRun | ScriptsFolders | ScriptsTimeout | ScriptsElevated => PanelId::Scripts,

            McpServers | McpActions | McpSlowStart => PanelId::Mcp,

            AutomationsTriggers => PanelId::Automations,

            AdvancedActivity
            | AdvancedIndexList
            | AdvancedHiddenEntries
            | AdvancedRebuildIndex
            | AdvancedUsageHistory
            | AdvancedDataFolder
            | AdvancedLog
            | AdvancedDetailedLog
            | AdvancedExportDiagnostics => PanelId::Advanced,

            AboutVersion | AboutUpdates | AboutLicence => PanelId::About,
        }
    }

    /// Whether this anchor lives inside the Screenshot panel's "More recording options" disclosure.
    pub const fn in_more_recording_options(self) -> bool {
        use RowAnchor::*;
        matches!(
            self,
            ScreenshotRecordResolution
                | ScreenshotRecordCountdown
                | ScreenshotRecordShowClicks
                | ScreenshotRecordArea
                | ScreenshotRecordEncoder
                | ScreenshotRecordAudioKbps
                | ScreenshotRecordSeparateTracks
                | ScreenshotRecordCursor
                | ScreenshotRecordGifWidth
        )
    }

    /// Whether this anchor lives inside the default key card's Advanced disclosure.
    pub const fn in_ai_advanced(self) -> bool {
        matches!(self, RowAnchor::AiAddress)
    }

    /// Whether this anchor lives inside the Dictation panel's "More engines" disclosure.
    pub const fn in_more_speech_engines(self) -> bool {
        use RowAnchor::*;
        matches!(
            self,
            DictationBackend | DictationApiKey | DictationCustomEndpoint
        )
    }
}

/// One ranked match returned by instant Settings Search.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub panel: PanelId,
    pub panel_name: &'static str,
    pub title: &'static str,
    pub anchor: Option<RowAnchor>,
    pub score: u32,
}

/// Extra plain-language synonyms per panel so everyday searches like "dark",
/// "light", "color", "colour", "accent", "glass", or "font" always find the right panel (R1).
fn panel_synonyms(panel: PanelId) -> &'static str {
    match panel {
        PanelId::Appearance => {
            "dark light mode color colour accent glass acrylic blur frost font typeface size theme"
        }
        PanelId::General => {
            "startup boot login hotkey summon windows key alt space backup export import"
        }
        PanelId::Shortcuts => "hotkey keybind binding chord hyper vim emacs keyboard map",
        PanelId::Files => "search drive folder index regex case path gitignore",
        PanelId::WebSearch => "google duckduckgo bing browser firefox chrome edge tabs history",
        PanelId::Ai => "chat llm openai claude anthropic gemini model searxng windows hello",
        PanelId::Dictation => "voice speech microphone mic whisper transcript audio",
        PanelId::Tts => "read aloud speak voice piper sapi",
        PanelId::About => "version update license credits",
        _ => "",
    }
}

/// Native-only Settings rows searchable inside Settings even when absent from
/// `settings_index::SETTINGS`.
const NATIVE_SETTINGS: &[Setting] = &[
    Setting {
        panel: "ai",
        panel_name: "AI Chat",
        title: "Effort for new chats",
        keywords: "effort thinking reasoning depth ai",
        icon: None,
    },
    Setting {
        panel: "ai",
        panel_name: "AI Chat",
        title: "Instructions",
        keywords: "instructions system prompt custom instructions ai chat",
        icon: None,
    },
];

/// Searches `settings` against `query`, ranking exact/prefix title matches
/// highest, followed by title substring, panel name, keywords, panel blurb, and synonyms.
pub fn search_settings(query: &str, settings: &[Setting]) -> Vec<SearchMatch> {
    let trimmed = query.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    if terms.is_empty() {
        return Vec::new();
    }

    let extra = NATIVE_SETTINGS.iter().filter(|extra| {
        let anchor = RowAnchor::for_setting(extra.panel, extra.title);
        !settings
            .iter()
            .any(|s| RowAnchor::for_setting(s.panel, s.title) == anchor)
    });

    let mut matches: Vec<SearchMatch> = settings
        .iter()
        .chain(extra)
        .filter_map(|setting| {
            let panel = PanelId::from_id(setting.panel)?;
            let title_lower = setting.title.to_ascii_lowercase();
            let panel_lower = setting.panel_name.to_ascii_lowercase();
            let keywords_lower = setting.keywords.to_ascii_lowercase();
            let blurb_lower = panel.blurb().to_ascii_lowercase();
            let synonyms = panel_synonyms(panel);

            // Every whitespace-separated term must match at least one field.
            let mut score = 0u32;
            for term in &terms {
                if title_lower == *term {
                    score += 400;
                } else if title_lower.starts_with(term) {
                    score += 260;
                } else if title_lower.split_whitespace().any(|w| w.starts_with(term)) {
                    score += 200;
                } else if title_lower.contains(term) {
                    score += 140;
                } else if panel_lower == *term || panel_lower.starts_with(term) {
                    score += 110;
                } else if panel_lower.contains(term) {
                    score += 80;
                } else if keywords_lower
                    .split_whitespace()
                    .any(|w| w.starts_with(term))
                {
                    score += 65;
                } else if keywords_lower.contains(term) {
                    score += 40;
                } else if blurb_lower
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| !w.is_empty() && w.starts_with(term))
                {
                    score += 32;
                } else if synonyms
                    .split_whitespace()
                    .any(|w| w == *term || w.starts_with(term))
                {
                    score += 24;
                } else {
                    return None;
                }
            }

            if title_lower == trimmed {
                score += 500;
            } else if title_lower.starts_with(&trimmed) {
                score += 250;
            } else if title_lower.contains(&trimmed) {
                score += 120;
            }

            Some(SearchMatch {
                panel,
                panel_name: setting.panel_name,
                title: setting.title,
                anchor: RowAnchor::for_setting(setting.panel, setting.title),
                score,
            })
        })
        .collect();

    matches.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.title.cmp(b.title))
            .then_with(|| a.panel_name.cmp(b.panel_name))
    });
    matches
}

#[cfg(test)]
mod tests {
    use super::*;
    use flashrail_core::settings_index::{PANELS, SETTINGS};
    use std::collections::HashSet;

    #[test]
    fn every_settings_index_panel_has_a_native_panel_id() {
        assert_eq!(PanelId::ALL.len(), PANELS.len());
        let native_ids: HashSet<&str> = PanelId::ALL.iter().map(|p| p.id()).collect();
        for panel in PANELS {
            assert!(
                native_ids.contains(panel),
                "settings_index::PANELS contains {panel:?} with no PanelId"
            );
        }
    }

    /// m5: Every entry in `settings_index::SETTINGS` must resolve to a valid,
    /// panel-matching native `RowAnchor` so Settings Search and deep links can
    /// always scroll to the exact target row.
    #[test]
    fn every_settings_index_entry_maps_to_a_valid_row_anchor() {
        let mut seen = HashSet::new();
        for setting in SETTINGS {
            let anchor =
                RowAnchor::for_setting(setting.panel, setting.title).unwrap_or_else(|| {
                    panic!(
                        "settings_index::SETTINGS entry ({:?}, {:?}) has no native RowAnchor",
                        setting.panel, setting.title
                    )
                });
            assert_eq!(
                anchor.panel().id(),
                setting.panel,
                "RowAnchor {anchor:?} belongs to {:?}, not {:?}",
                anchor.panel().id(),
                setting.panel
            );
            assert!(
                seen.insert(anchor),
                "RowAnchor {anchor:?} is mapped by more than one setting"
            );
        }
    }

    #[test]
    fn summon_hotkey_anchor_preserves_exact_settings_index_title() {
        let found = search_settings("Summon hotkey", SETTINGS);
        assert!(!found.is_empty());
        assert_eq!(found[0].title, "Summon hotkey");
        assert_eq!(found[0].panel, PanelId::General);
        assert_eq!(found[0].anchor, Some(RowAnchor::GeneralSummonHotkey));
    }

    #[test]
    fn history_deep_link_normalizes_to_dictation_transcripts() {
        assert_eq!(
            PanelId::resolve_deep_link("history"),
            Some((PanelId::Dictation, Some(RowAnchor::DictationTranscripts)))
        );
        assert_eq!(
            PanelId::resolve_deep_link("HISTORY"),
            Some((PanelId::Dictation, Some(RowAnchor::DictationTranscripts)))
        );
        assert_eq!(
            PanelId::resolve_deep_link("files"),
            Some((PanelId::Files, None))
        );
        assert_eq!(PanelId::resolve_deep_link("nonexistent"), None);
    }

    #[test]
    fn search_ranks_exact_title_above_keywords_and_handles_empty() {
        assert!(search_settings("", SETTINGS).is_empty());
        assert!(search_settings("   ", SETTINGS).is_empty());
        assert!(search_settings("zzzz_never_matches_anything", SETTINGS).is_empty());

        let gitignore = search_settings("gitignore", SETTINGS);
        assert!(
            gitignore
                .iter()
                .any(|m| m.anchor == Some(RowAnchor::FilesFollowIgnoreRules)),
            "expected D332 gitignore setting in search results"
        );

        let theme = search_settings("Theme", SETTINGS);
        assert_eq!(theme[0].anchor, Some(RowAnchor::AppearanceTheme));
    }
}
