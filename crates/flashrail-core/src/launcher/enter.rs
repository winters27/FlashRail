//! Enter on a result row, carried out: the brain's half of [`rows::enter`].
//!
//! The rule says what a row's kind does; this runs it with the brain's own calls, as v0.4.8's
//! launcher ran them from the page, and says what the launcher does next. A row whose kind opens
//! a view the launcher does not draw natively yet is refused by name, and nothing is counted for
//! it.

use crate::commands::launch::ObjectRef;
use crate::core::Core;
use crate::emoji::Primary;
use crate::launcher::rows::{self, after_launch, After, Capture, Enter, Row, Then};

/// Live extension command session handed to the native GPUI extension view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionLaunch {
    pub session: String,
    pub title: String,
    pub extension_title: String,
    pub extension: String,
    pub command: String,
    pub stored_fields: serde_json::Map<String, serde_json::Value>,
}

/// What the launcher does after Enter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Follow {
    /// Nothing more: it stays, or the brain has already put it away.
    Nothing,
    /// The list is searched again.
    SearchAgain,
    /// The field is emptied and the first row selected.
    ClearQuery,
    /// A switch flipped: every switch on screen reads where it is now, in place.
    RefreshSwitches,
    /// File search was asked to start: whether files can be searched is asked again.
    AskFileSearchAgain,
    /// Open the embedded Emoji Picker view inside the launcher.
    OpenEmoji,
    /// Open the embedded Clipboard History view inside the launcher.
    OpenClipboard,
    /// Open the embedded App Volume view inside the launcher.
    OpenAppVolume,
    /// Open the embedded Processes view inside the launcher.
    OpenProcesses,
    /// Open the embedded Window Controls ("Press On Screen") view inside the launcher.
    OpenControls,
    /// Open the embedded Save Workspace naming prompt inside the launcher.
    OpenSaveWorkspace,
    /// Open the embedded Widgets board inside the launcher.
    OpenWidgets,
    /// Open the embedded Extension Store inside the launcher.
    OpenStore { updates: bool, widgets: bool },
    /// Open a running Raycast extension view inside the launcher.
    OpenExtension(ExtensionLaunch),
    /// Borrow the search field to fill a quicklink's `{query}` placeholder.
    FillQuicklink {
        id: String,
        title: String,
        link: String,
    },
    /// Borrow the search field to step through a snippet's named `{field}` holes.
    FillSnippet {
        id: String,
        title: String,
        fields: Vec<String>,
    },
    /// Prompt for any script positional arguments, then run the script and show its output.
    RunScript {
        path: String,
        title: String,
        args: Vec<crate::scripts::ScriptArgSpec>,
    },
    /// The row opens a view the launcher does not draw natively yet: nothing was done, and the
    /// message names the view, drawn in place of the list rather than on the status line.
    NotDrawn,
}

/// What Enter did: the words a status line would show, and what the launcher does next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opened {
    pub message: String,
    pub follow: Follow,
}

impl Opened {
    fn said(message: impl Into<String>, follow: Follow) -> Opened {
        Opened {
            message: message.into(),
            follow,
        }
    }

    /// Enter reached `view`, which the launcher does not draw natively yet.
    fn not_drawn(view: &str) -> Opened {
        Opened::said(not_drawn(view), Follow::NotDrawn)
    }
}

/// The words for a view the launcher does not draw natively yet: the headline drawn in place of
/// the list.
pub fn not_drawn(view: &str) -> String {
    format!("{view} is not in {} yet", crate::PRODUCT_NAME)
}

/// What is drawn in place of the list for a summon that opens something the native launcher
/// does not draw yet, by its name: the window switcher, acting on a selection, or the view a
/// command run by its id opens (v0.4.8's `openHere`). `None` for first-run Welcome (lands on
/// the live root list), a plain summon, or a command that is launched.
pub fn summoned(summon: &crate::presenter::Summon) -> Option<String> {
    use crate::presenter::Summon;
    let view = match summon {
        Summon::Run(id) => crate::launcher::rows::view_of_id(id)?,
        Summon::ActOn(_)
        | Summon::Switcher
        | Summon::Welcome
        | Summon::Toggle { .. }
        | Summon::Show { .. } => {
            return None;
        }
    };
    Some(not_drawn(&capitalised(view)))
}

/// The words in place of the list when a route opens Flashrail's settings, which are not drawn by
/// the native launcher yet.
pub fn settings_not_drawn() -> String {
    not_drawn("Settings")
}

/// The line under that headline.
pub const NOT_DRAWN_HINT: &str = "It comes to this launcher in a later update.";

/// What Enter on Conversations says while there is no conversation, the launcher staying.
pub const NOTHING_ASKED: &str = "Nothing has been asked yet.";

fn target(row: &Row) -> ObjectRef {
    ObjectRef {
        id: row.id.clone(),
        mode: row.mode.clone(),
        target: row.target.clone(),
        title: row.title.clone(),
        address: row.address.clone(),
        program: row.program.clone(),
    }
}

async fn count(core: &'static Core, row: &Row, query: &str, history: bool) {
    let typed = (!query.is_empty()).then(|| query.to_string());
    if let Err(why) =
        crate::commands::launch::record_use(core, row.id.clone(), typed, Some(history)).await
    {
        crate::say!("{} was not counted: {why}", row.id);
    }
}

async fn run(
    core: &'static Core,
    action: &str,
    row: &Row,
    argument: Option<String>,
) -> Result<String, String> {
    crate::commands::launch::run_action(core, action.to_string(), target(row), argument)
        .await
        .map(|outcome| outcome.message)
}

/// Enter on `row`, chosen with `query` in the field.
pub async fn open(core: &'static Core, row: Row, query: String) -> Result<Opened, String> {
    match rows::enter(&row) {
        Enter::Emoji => {
            count(core, &row, &query, true).await;
            let primary: Primary = core.prefs.inner.lock().await.emoji.primary;
            let message = match primary {
                Primary::Paste => {
                    crate::commands::system::dismiss(core);
                    run(core, "flashrail.emoji.paste", &row, None).await?
                }
                Primary::Copy => {
                    let said = run(core, "flashrail.clipboard.copy", &row, None).await?;
                    crate::commands::system::dismiss(core);
                    said
                }
            };
            Ok(Opened::said(message, Follow::ClearQuery))
        }
        Enter::Action {
            action,
            argument,
            count: counted,
            then,
        } => {
            if counted {
                count(core, &row, &query, true).await;
            }
            let message = run(core, action, &row, argument).await?;
            Ok(match then {
                Then::Stay => Opened::said(message, Follow::Nothing),
                Then::Dismiss => {
                    crate::commands::system::dismiss(core);
                    Opened::said(message, Follow::Nothing)
                }
                Then::SearchAgain => Opened::said(message, Follow::SearchAgain),
            })
        }
        Enter::KindPrimary => {
            let actions =
                crate::commands::launch::actions_for(core, row.mode.clone(), None).await?;
            let Some(primary) = actions.into_iter().find(|one| one.primary) else {
                return Err(format!("Nothing is bound to Enter for {}", row.mode));
            };
            let message = run(core, &primary.id, &row, None).await?;
            crate::commands::system::dismiss(core);
            Ok(Opened::said(message, Follow::Nothing))
        }
        Enter::ApplyUpdates => {
            crate::commands::extension_updates::apply_extension_updates(core, None).await?;
            // The row says how the batch goes, from its events: nothing on the status line.
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::SetUpFileSearch => {
            let message = crate::commands::search::start_file_search(core).await?;
            // Asked again rather than assumed: starting a program is a request, not a result.
            Ok(Opened::said(message, Follow::AskFileSearchAgain))
        }
        Enter::Capture(what) => {
            count(core, &row, &query, true).await;
            let message = match what {
                Capture::Area => {
                    crate::commands::system::begin_capture(core).await?;
                    String::new()
                }
                Capture::Screen => crate::commands::system::capture_screen(core).await?,
                Capture::LastRegion => {
                    if crate::commands::system::last_region(core).is_some() {
                        crate::dismiss_main(core);
                    }
                    crate::commands::system::run_last_region(core).await?
                }
                Capture::Delay(secs) => {
                    crate::commands::system::capture_after(core, secs)?;
                    crate::dismiss_main(core);
                    String::new()
                }
                Capture::AnnotateLastRecording => {
                    crate::commands::system::open_annotate_last_recording(core).await?
                }
                Capture::MarkUp => match crate::bindings::last_image(core) {
                    Ok(object) => {
                        if !core.shell.can_open(crate::presenter::Window::Markup) {
                            return Ok(Opened::not_drawn("The markup window"));
                        }
                        let id = object
                            .id
                            .parse::<i64>()
                            .map_err(|_| "could not read that clipboard entry".to_string())?;
                        crate::commands::system::mark_up(core, id)?;
                        String::new()
                    }
                    Err(_) => "nothing has been copied as a picture yet".to_string(),
                },
                Capture::ExtractText => {
                    crate::commands::launch::extract_text_from_last_image(core).await?
                }
                Capture::Scroll => {
                    crate::dismiss_main(core);
                    let region = crate::commands::system::choose_region(
                        core,
                        crate::commands::system::Purpose::Scroll,
                    )
                    .await?;
                    crate::commands::system::capture_scrolling_region(core, region).await?
                }
                Capture::RecordVideo => {
                    crate::dismiss_main(core);
                    crate::commands::system::begin_recording(
                        core,
                        crate::record::RecordFormat::Mp4,
                    )
                    .await?
                }
                Capture::RecordGif => {
                    crate::dismiss_main(core);
                    crate::commands::system::begin_recording(
                        core,
                        crate::record::RecordFormat::Gif,
                    )
                    .await?
                }
            };
            Ok(Opened::said(message, Follow::Nothing))
        }
        Enter::OpenFile => {
            count(core, &row, &query, true).await;
            crate::commands::search::open_path(core, row.target.clone()).await?;
            crate::commands::system::dismiss(core);
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::Snippet => {
            let target = row.target.clone();
            let holes = tokio::task::spawn_blocking(move || {
                crate::snippets::commands::snippet_fields(core, target).unwrap_or_default()
            })
            .await
            .unwrap_or_default();
            if holes.is_empty() {
                launch(core, row, query).await
            } else {
                count(core, &row, &query, true).await;
                Ok(Opened::said(
                    String::new(),
                    Follow::FillSnippet {
                        id: row.target,
                        title: row.title,
                        fields: holes,
                    },
                ))
            }
        }
        Enter::QuicklinkArg => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(
                String::new(),
                Follow::FillQuicklink {
                    id: row.target,
                    title: row.title,
                    link: row.subtitle,
                },
            ))
        }
        Enter::Script => {
            count(core, &row, &query, true).await;
            let path = row.target.clone();
            let args = tokio::task::spawn_blocking(move || {
                crate::commands::scripts::script_argument_specs(path)
            })
            .await
            .unwrap_or_default();
            Ok(Opened::said(
                String::new(),
                Follow::RunScript {
                    path: row.target,
                    title: row.title,
                    args,
                },
            ))
        }
        Enter::OpenSettings(section) => {
            count(core, &row, &query, true).await;
            crate::commands::settings::open_settings(core, section).await?;
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::EmojiPicker => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenEmoji))
        }
        Enter::Clipboard => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenClipboard))
        }
        Enter::AppVolume => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenAppVolume))
        }
        Enter::Processes => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenProcesses))
        }
        Enter::WindowControls => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenControls))
        }
        Enter::SaveWorkspace => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenSaveWorkspace))
        }
        Enter::Widgets => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenWidgets))
        }
        Enter::Store { updates, widgets } => {
            count(core, &row, &query, true).await;
            Ok(Opened::said(String::new(), Follow::OpenStore { updates, widgets }))
        }
        Enter::OpenAsk => {
            count(core, &row, &query, true).await;
            crate::commands::ai::ask_window(core)?;
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::OpenConversations => {
            count(core, &row, &query, true).await;
            if crate::commands::ai::ai_conversations(core).is_empty() {
                return Ok(Opened::said(NOTHING_ASKED, Follow::Nothing));
            }
            let route = crate::commands::ai::encode_ask_route(
                &crate::commands::ai::AskOpen::Conversations,
            );
            crate::commands::ai::ask_window_route(core, &route)?;
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::ResumeConversation => {
            count(core, &row, &query, true).await;
            let route = crate::commands::ai::encode_ask_route(
                &crate::commands::ai::AskOpen::Resume(row.target.clone()),
            );
            crate::commands::ai::ask_window_route(core, &route)?;
            Ok(Opened::said(String::new(), Follow::Nothing))
        }
        Enter::View(view) => Ok(Opened::not_drawn(&capitalised(view))),
        Enter::Ask => ask(core, &query).await,
        Enter::Launch => launch(core, row, query).await,
    }
}

/// What was typed, asked of the AI as Tab asks it (Quick AI's fallback command, D235): nobody
/// set up to answer is said on the status line where the search still is, and an answer opens
/// the native AI Chat window with the question queued.
async fn ask(core: &'static Core, query: &str) -> Result<Opened, String> {
    let ready = crate::commands::ai::ai_ready(core).await?;
    let asker = crate::launcher::chip::Asker::from(&ready);
    if let Some(said) = crate::launcher::chip::not_ready(&asker) {
        return Ok(Opened::said(said, Follow::Nothing));
    }
    let intent = if query.trim().is_empty() {
        crate::commands::ai::AskOpen::Default
    } else {
        crate::commands::ai::AskOpen::Ask(query.to_string())
    };
    let route = crate::commands::ai::encode_ask_route(&intent);
    crate::commands::ai::ask_window_route(core, &route)?;
    Ok(Opened::said(String::new(), Follow::ClearQuery))
}

/// Through the index, as every row with no rule of its own goes.
async fn launch(core: &'static Core, row: Row, query: String) -> Result<Opened, String> {
    let launched = crate::commands::launch::launch_command(core, row.id.clone(), Some(query))
        .await
        .map_err(|why| crate::launcher::footer::could_not_open(&why))?;
    match after_launch(&launched.mode, &launched.session, launched.toggle) {
        After::Dismiss => {
            crate::commands::system::dismiss(core);
            Ok(Opened::said(launched.message, Follow::Nothing))
        }
        // A switch says where it is now; anything else that ran in place says it ran.
        After::Stay if launched.mode != "system" => {
            Ok(Opened::said(format!("Ran {}", row.title), Follow::Nothing))
        }
        After::Stay => Ok(Opened::said(launched.message, Follow::Nothing)),
        After::Switch => Ok(Opened::said(launched.message, Follow::RefreshSwitches)),
        After::View => Ok(Opened::said(
            String::new(),
            Follow::OpenExtension(ExtensionLaunch {
                session: launched.session,
                title: launched.title,
                extension_title: launched.extension_title,
                extension: launched.extension,
                command: launched.command,
                stored_fields: launched.stored_fields,
            }),
        )),
    }
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::presenter::Summon;

    /// A summon for something not drawn natively names it; a command run by id that opens a
    /// view names the view, one that is launched names nothing; a plain summon names nothing.
    #[test]
    fn a_summon_names_what_the_native_launcher_does_not_draw() {
        assert_eq!(summoned(&Summon::Switcher), None);
        assert_eq!(summoned(&Summon::Welcome), None);
        assert_eq!(summoned(&Summon::ActOn(Vec::new())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:appVolume".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:processes".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:controls".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:save-workspace".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:widgets".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:store".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:store-updates".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:clipboard".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:emoji".into())), None);
        assert_eq!(summoned(&Summon::Run("flashrail:ask".into())), None);
        assert_eq!(summoned(&Summon::Run("app:notepad".into())), None);
        assert_eq!(
            summoned(&Summon::Show {
                pressed_at: std::time::Instant::now()
            }),
            None
        );
    }
}
