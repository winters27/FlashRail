//! The API layer: what an extension can ask of Flashrail.
//!
//! Signatures follow the MIT `@raycast/api` type declarations, which are the
//! spec. Coverage is the M1 subset and grows as extensions demand it.
//!
//! Anything not implemented returns a JSON-RPC error naming the method rather
//! than a silent default, so gaps show up in the log as gaps.

use std::sync::Arc;

use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::bridge::{Alert, Bridge, Clip};
use super::permission::{self, Permits};
use super::rpc::RpcError;
use super::storage::Storage;

/// Something the extension wants the UI to do.
///
/// The API layer never touches the window directly. It emits these and the
/// Tauri layer forwards them, which keeps the protocol testable without a UI.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum UiEvent {
    /// A batch of tree patches from the reconciler.
    Render {
        session: String,
        ops: Value,
    },
    ShowToast {
        session: String,
        id: String,
        title: String,
        message: String,
        style: String,
        /// The toast's buttons, each `{title, shortcut, handler}`.
        ///
        /// Carried rather than interpreted. A toast action is an ordinary
        /// callback the worker registered in the ordinary registry, so what
        /// arrives here is the handler id the window activates through
        /// `activate_handler` like every other action in a command. Nothing in
        /// Rust decides what one of them does, which is the whole point: a
        /// second way to run an extension's code would be a second thing to
        /// get the permissions right in.
        actions: Value,
    },
    UpdateToast {
        session: String,
        id: String,
        title: String,
        message: String,
        style: String,
        actions: Value,
    },
    HideToast {
        session: String,
        id: String,
    },
    ShowHud {
        session: String,
        text: String,
    },
    SetSearchText {
        session: String,
        text: String,
    },
    /// How deep the command's own view stack is now.
    ///
    /// `Action.Push` and `useNavigation().push` put a second screen on top of
    /// the first inside the same worker, and the window cannot see that
    /// happen: an op stream that replaces the root's child looks the same
    /// whether a command re-rendered itself or opened something new. Without
    /// being told, Escape on a pushed screen closes the whole command, which
    /// is the wrong half of "back".
    ///
    /// `pop` is the handler id to activate to go back one. Named here rather
    /// than agreed in advance, because a constant written on both sides of a
    /// wire is two constants and only one of them gets changed.
    Navigation {
        session: String,
        depth: u64,
        pop: String,
    },
    PopToRoot {
        session: String,
    },
    CloseMainWindow {
        session: String,
    },
    OpenPreferences {
        session: String,
        extension: String,
        command: Option<String>,
    },
    /// A command died on its own.
    ///
    /// Was logged and dropped, which left the window waiting for a first
    /// render that was never coming. An extension that crashes on load is
    /// indistinguishable from one that is slow, and the user gets an empty
    /// screen with no way to tell which.
    Crashed {
        session: String,
        reason: String,
    },
    /// A command Flashrail closed, rather than one that ended.
    ///
    /// Separate from [`Self::Crashed`] because nothing went wrong and the
    /// window should not say that anything did. Flashrail lets a view go when
    /// nobody can see it any more, and a window still drawing that view has to
    /// be told: the tree it is holding is a picture of a worker that is gone,
    /// and every action on it would fail with "no such session".
    Closed {
        session: String,
        reason: String,
    },
    /// `launchCommand`: open `name`, a command of the asking session's own `extension`, with
    /// its arguments and launch context.
    LaunchCommand {
        session: String,
        extension: String,
        name: String,
        arguments: serde_json::Map<String, Value>,
        context: Option<Value>,
    },
}

/// A toast's buttons, kept only if each one can actually be pressed.
///
/// A button with no handler is a button that does nothing, and drawing one is
/// worse than drawing none: somebody presses it, the toast stays, and there is
/// no way to tell whether the extension is slow or the button is dead. The
/// window's own rule for an action with no callback is the same one, and this
/// is where a toast's buttons meet it.
///
/// Anything that is not an array is no buttons rather than an error. This
/// arrives from a worker running somebody else's code, and a malformed field
/// should cost the buttons, not the message.
fn toast_actions(params: &Value) -> Value {
    let kept: Vec<Value> = params
        .get("actions")
        .and_then(Value::as_array)
        .map(|all| {
            all.iter()
                .filter(|one| {
                    one.get("handler")
                        .and_then(Value::as_str)
                        .is_some_and(|id| !id.is_empty())
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    Value::Array(kept)
}

pub struct ApiLayer {
    events: mpsc::UnboundedSender<UiEvent>,
    /// Everything an extension can reach outside its own process.
    bridge: Arc<dyn Bridge>,
    storage: Arc<Storage>,
    /// Whether it is allowed to. Separate from `bridge`, which is how a thing
    /// gets done rather than whether it may be: one of them would otherwise
    /// have to refuse in the middle of doing.
    permits: Arc<dyn Permits>,
    /**
    Where "this extension took nine hundred milliseconds to open" is written
    down.

    Here rather than at the call that launched it, because this layer is the
    first thing in Rust that hears from the extension itself. The launch
    returns as soon as the worker has been told to start; everything a person
    is actually waiting for happens afterwards, inside the worker, and lands
    here as the first thing it asks Flashrail to draw.

    Handed in rather than reached for, so the layer's dependencies stay
    visible and a test can drive it with timings of its own.
    */
    timings: crate::timing::Timings,
    /// The bridge calls' share of the blocking pool, a lane for each kind by its worst wait:
    /// every call can wait without bound, so each kind is held to its own width whatever the
    /// extensions ask, and a kind that waits for a person never holds up one that does not.
    ///
    /// The clipboard and the selection, which wait on another program's lock.
    clipboard_lane: crate::threads::Lane,
    /// Opening something and listing or looking up applications, which wait on a program's start.
    open_lane: crate::threads::Lane,
    /// Confirmations, which wait for a person.
    confirm_lane: crate::threads::Lane,
    /// Who hears a command end, so a question it asked is taken back with it.
    ended: Option<Arc<dyn crate::exthost::Ended>>,
}

/// How many clipboard and selection calls run at once.
pub const CLIPBOARD_CALLS_AT_ONCE: usize = 4;
/// How many calls that open something or look up applications run at once.
pub const OPEN_CALLS_AT_ONCE: usize = 3;
/// How many confirmations are asked at once: one dialog is all a person can answer.
pub const CONFIRMATIONS_AT_ONCE: usize = 1;

/// The host of an address, or a word for what kind it is.
///
/// What an extension opens is often a credential. A login URL carries its
/// payload in the fragment and a share link carries it in the path, so the
/// only part of one that is safe to write down is the host it is going to.
pub fn host_of(target: &str) -> String {
    // Split by hand rather than with a URL parser, because the answer needed
    // here is one field and a dependency for it would be a dependency for a
    // log line.
    let Some((scheme, rest)) = target.split_once("://") else {
        // Not a URL at all, which is the ordinary case for a file or a folder.
        return "a path".to_string();
    };

    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        // Credentials can sit before the host in a URL, and they are the one
        // part of it this is most careful to leave out.
        .rsplit('@')
        .next()
        .unwrap_or_default();

    if host.is_empty() {
        scheme.to_string()
    } else {
        host.to_string()
    }
}

impl ApiLayer {
    pub fn new(
        events: mpsc::UnboundedSender<UiEvent>,
        bridge: Arc<dyn Bridge>,
        storage: Arc<Storage>,
        permits: Arc<dyn Permits>,
        timings: crate::timing::Timings,
    ) -> Self {
        Self {
            events,
            bridge,
            storage,
            permits,
            timings,
            clipboard_lane: crate::threads::Lane::new(
                "extension clipboard",
                CLIPBOARD_CALLS_AT_ONCE,
            ),
            open_lane: crate::threads::Lane::new("extension open", OPEN_CALLS_AT_ONCE),
            confirm_lane: crate::threads::Lane::new(
                "extension confirmation",
                CONFIRMATIONS_AT_ONCE,
            ),
            ended: None,
        }
    }

    /// The same layer, with `ended` told as each command ends and when the host stops.
    pub fn with_ended(mut self, ended: Arc<dyn crate::exthost::Ended>) -> Self {
        self.ended = Some(ended);
        self
    }

    /// Who decides whether a capability may be used.
    ///
    /// Exposed so the built-in actions the window performs on an extension's
    /// behalf ask the same question the API layer does. They reach the same
    /// capabilities by another route, and for a while they did it without
    /// asking anybody.
    /// Where `LocalStorage` lives.
    ///
    /// Exposed so removing an extension can empty it. This is the one store
    /// the running application already has open, and a second connection
    /// opened for the removal would be a second answer to what an extension's
    /// storage is.
    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    pub fn permits(&self) -> &Arc<dyn Permits> {
        &self.permits
    }

    /// Where what an extension costs is written down.
    ///
    /// Exposed so the host can record the memory a command was holding when it
    /// was closed. That is the last moment the number exists, and it is read
    /// from the unload's own reply rather than from anything this layer hears.
    pub fn timings(&self) -> &crate::timing::Timings {
        &self.timings
    }

    /// Handles one API call from a session. `extension` scopes storage.
    ///
    /// Async because two of these wait on the world: a confirmation waits for
    /// the person, and the clipboard waits for whichever application currently
    /// holds it. Both run off the runtime's worker threads rather than on one.
    pub async fn dispatch(
        &self,
        session: &str,
        extension: &str,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        /*
         * Nothing runs before it is allowed to.
         *
         * At the top rather than inside each arm, because a check written
         * twenty-two times is a check that will be missed once, and the one it
         * is missed on is a new method somebody added in a hurry.
         *
         * A method with no row in `permission::NEEDED` is refused rather than
         * run. It is the same answer an unknown method already got, and it
         * means the failure of forgetting a row is an extension that cannot
         * call the thing, never an extension that calls it unpermitted.
         */
        let Some(needs) = permission::needed(method) else {
            return Err(RpcError::method_not_found(method));
        };

        if let Err(why) = self.permits.allow(extension, needs).await {
            return Err(RpcError::internal(why));
        }

        /*
         * The moment the waiting ends, for whoever is timing it.
         *
         * The first thing the person can see, and nothing before it. A command
         * that reads its saved settings before drawing has not appeared yet,
         * and counting that as arrival would report the slow extensions as
         * fast. These three are the only ways an extension puts something in
         * front of somebody: a view draws, and the commands that draw nothing
         * report with a toast or with a message across the screen.
         *
         * `opening_showed` takes the entry, so the renders after the first one
         * cost a lookup that misses and nothing else.
         */
        if matches!(method, "UI/render" | "UI/showHud" | "UI/showToast") {
            self.timings.opening_showed(extension);
        }

        let string = |key: &str| -> String {
            params
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string()
        };

        match method {
            "UI/render" => {
                let ops = params.get("ops").cloned().unwrap_or_else(|| json!([]));
                self.emit(UiEvent::Render {
                    session: session.to_string(),
                    ops,
                });
                Ok(Value::Null)
            }

            "UI/showToast" => {
                self.emit(UiEvent::ShowToast {
                    session: session.to_string(),
                    id: string("id"),
                    title: string("title"),
                    message: string("message"),
                    style: string("style"),
                    actions: toast_actions(params),
                });
                Ok(Value::Null)
            }

            "UI/updateToast" => {
                self.emit(UiEvent::UpdateToast {
                    session: session.to_string(),
                    id: string("id"),
                    title: string("title"),
                    message: string("message"),
                    style: string("style"),
                    actions: toast_actions(params),
                });
                Ok(Value::Null)
            }

            "UI/hideToast" => {
                self.emit(UiEvent::HideToast {
                    session: session.to_string(),
                    id: string("id"),
                });
                Ok(Value::Null)
            }

            "UI/showHud" => {
                self.emit(UiEvent::ShowHud {
                    session: session.to_string(),
                    text: string("text"),
                });
                Ok(Value::Null)
            }

            "UI/setSearchText" => {
                self.emit(UiEvent::SetSearchText {
                    session: session.to_string(),
                    text: string("text"),
                });
                Ok(Value::Null)
            }

            "UI/navigation" => {
                self.emit(UiEvent::Navigation {
                    session: session.to_string(),
                    depth: params.get("depth").and_then(Value::as_u64).unwrap_or(1),
                    pop: string("pop"),
                });
                Ok(Value::Null)
            }

            "UI/popToRoot" => {
                self.emit(UiEvent::PopToRoot {
                    session: session.to_string(),
                });
                Ok(Value::Null)
            }

            "UI/closeMainWindow" => {
                self.emit(UiEvent::CloseMainWindow {
                    session: session.to_string(),
                });
                Ok(Value::Null)
            }

            "UI/openExtensionPreferences" => {
                self.emit(UiEvent::OpenPreferences {
                    session: session.to_string(),
                    extension: extension.to_string(),
                    command: None,
                });
                Ok(Value::Null)
            }

            "Command/launch" => {
                let payload = params.get("payload").unwrap_or(params);
                let name = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let other = payload
                    .get("extensionName")
                    .and_then(Value::as_str)
                    .filter(|named| !named.is_empty() && *named != extension);
                if name.is_empty() || other.is_some() {
                    return Err(RpcError::internal(
                        "Widgets can only open commands from their own extension.",
                    ));
                }
                self.emit(UiEvent::LaunchCommand {
                    session: session.to_string(),
                    extension: extension.to_string(),
                    name,
                    arguments: payload
                        .get("arguments")
                        .and_then(Value::as_object)
                        .cloned()
                        .unwrap_or_default(),
                    context: payload.get("context").filter(|it| !it.is_null()).cloned(),
                });
                Ok(Value::Null)
            }

            "UI/openCommandPreferences" => {
                let cmd = string("command");
                self.emit(UiEvent::OpenPreferences {
                    session: session.to_string(),
                    extension: extension.to_string(),
                    command: (!cmd.is_empty()).then_some(cmd),
                });
                Ok(Value::Null)
            }

            "Storage/get" => Ok(self.storage.get(extension, &string("key"))),

            "Storage/set" => {
                let value = params.get("value").cloned().unwrap_or(Value::Null);
                self.storage
                    .set(extension, &string("key"), &value)
                    .map_err(|err| RpcError::internal(format!("could not save: {err}")))?;
                Ok(Value::Null)
            }

            "Storage/remove" => {
                self.storage
                    .remove(extension, &string("key"))
                    .map_err(|err| RpcError::internal(format!("could not remove: {err}")))?;
                Ok(Value::Null)
            }

            "Storage/clear" => {
                self.storage
                    .clear(extension)
                    .map_err(|err| RpcError::internal(format!("could not clear: {err}")))?;
                Ok(Value::Null)
            }

            "Storage/list" => Ok(Value::Object(self.storage.list(extension))),

            // ------------------------------------------------------ clipboard
            //
            // These were the gap that mattered. The host has always called
            // them and nothing answered, so `Clipboard.copy` (which is close
            // to the most-used call in the whole Raycast ecosystem) failed
            // with "method not found" in every extension that used it.
            "Clipboard/copy" => {
                let clip = clip_from(params.get("content"), params.get("options"));
                self.blocking(&self.clipboard_lane, move |bridge| {
                    bridge.clipboard_write(&clip)
                })
                .await?;
                Ok(Value::Null)
            }

            "Clipboard/paste" => {
                let clip = clip_from(params.get("content"), params.get("options"));
                self.blocking(&self.clipboard_lane, move |bridge| {
                    bridge.clipboard_paste(&clip)
                })
                .await?;
                Ok(Value::Null)
            }

            "Clipboard/clear" => {
                self.blocking(&self.clipboard_lane, |bridge| bridge.clipboard_clear())
                    .await?;
                Ok(Value::Null)
            }

            "Clipboard/readContent" => {
                let clip = self
                    .blocking(&self.clipboard_lane, |bridge| bridge.clipboard_read())
                    .await?;
                // Shaped as Raycast's `Clipboard.ReadContent`: the keys are
                // present and null rather than absent, because extensions
                // destructure this rather than probing it.
                Ok(json!({
                    "text": clip.text,
                    "html": clip.html,
                    "file": clip.file,
                }))
            }

            // ---------------------------------------------------- applications
            "Application/open" => {
                let target = string("target");
                if target.is_empty() {
                    return Err(RpcError::internal("open was given nothing to open"));
                }
                let with = params
                    .get("appId")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);

                // **The host and nothing after it.** An address an extension
                // opens is often a credential: this line was written with the
                // whole URL in it and the first thing it logged was a Proton
                // login payload, which is a token sitting in a file that syncs
                // nowhere but lives forever. The host is what says whether the
                // call was reached, which is all this is for.
                crate::say!("open: {}", crate::exthost::api::host_of(&target));

                self.blocking(&self.open_lane, move |bridge| {
                    bridge.open(&target, with.as_deref())
                })
                .await?;
                Ok(Value::Null)
            }

            "Application/getDefault" => {
                let target = string("target");
                if target.is_empty() {
                    return Err(RpcError::internal("getDefault was given nothing"));
                }

                let found = self
                    .blocking(&self.open_lane, move |bridge| {
                        bridge.default_application(&target)
                    })
                    .await?;

                // Null rather than an error when nothing is registered. An
                // address with no handler is an ordinary state of a machine,
                // not a fault in the extension that asked about it.
                match found {
                    Some(app) => serde_json::to_value(app)
                        .map_err(|err| RpcError::internal(format!("could not describe it: {err}"))),
                    None => Ok(Value::Null),
                }
            }

            "Application/list" => {
                let apps = self
                    .blocking(&self.open_lane, |bridge| bridge.applications())
                    .await?;
                serde_json::to_value(apps).map_err(|err| {
                    RpcError::internal(format!("could not list applications: {err}"))
                })
            }

            // ------------------------------------------------------------- ui
            "UI/getSelectedText" => {
                let selected = self
                    .blocking(&self.clipboard_lane, |bridge| bridge.selected_text())
                    .await?;

                // An empty string rather than null when nothing is selected,
                // because the call is typed as returning a string and every
                // extension using it goes straight to `.trim()`.
                Ok(Value::String(selected.unwrap_or_default()))
            }

            "UI/confirmAlert" => {
                let alert = alert_from(params.get("payload").unwrap_or(params));
                let session = session.to_string();
                let answered = self
                    .blocking(&self.confirm_lane, move |bridge| bridge.confirm(&session, &alert))
                    .await?;
                Ok(Value::Bool(answered))
            }

            _ => Err(RpcError::method_not_found(method)),
        }
    }

    /// Runs one bridge call off the runtime's worker threads.
    ///
    /// Every capability here can block for an unbounded time: the clipboard is
    /// a single system-wide resource held under a lock by whoever last wrote
    /// to it, and a confirmation waits for a person. Doing either inline would
    /// stall a Tokio worker, and with enough sessions that starves the runtime
    /// that is also driving search. Through the lane of its kind, so stuck calls never hold more
    /// of the blocking pool than the lane's width, and never wait behind another kind's.
    async fn blocking<T, F>(
        &self,
        lane: &crate::threads::Lane,
        work: F,
    ) -> Result<T, RpcError>
    where
        T: Send + 'static,
        F: FnOnce(&dyn Bridge) -> Result<T, String> + Send + 'static,
    {
        let bridge = self.bridge.clone();

        lane.run(move || work(bridge.as_ref()))
            .await
            .map_err(|err| RpcError::internal(format!("that call did not finish: {err}")))?
            .map_err(RpcError::internal)
    }

    /// Tells the window a command died.
    ///
    /// Not part of `dispatch`, because a crash is the one thing an extension
    /// cannot report about itself.
    pub fn report_crash(&self, session: &str, reason: &str) {
        self.session_ended(session);
        self.emit(UiEvent::Crashed {
            session: session.to_string(),
            reason: reason.to_string(),
        });
    }

    /// A session was let go: what it asked and nobody answered is taken back.
    pub fn session_ended(&self, session: &str) {
        if let Some(ended) = &self.ended {
            ended.session_ended(session);
        }
    }

    /// The host stopped answering: every extension's question is taken back.
    pub fn host_ended(&self) {
        if let Some(ended) = &self.ended {
            ended.host_ended();
        }
    }

    pub(crate) fn emit(&self, event: UiEvent) {
        // A closed receiver means the UI is gone, which is not the extension's
        // problem and not worth failing its call over.
        let _ = self.events.send(event);
    }
}

/// Reads Raycast's `Clipboard.Content`, which is deliberately loose.
///
/// It may be a bare string, a number, or an object carrying any of `text`,
/// `html` and `file`. Extensions in the wild use all four forms, so accepting
/// only the documented object would break most of them.
fn clip_from(content: Option<&Value>, options: Option<&Value>) -> Clip {
    let concealed = options
        .and_then(|o| o.get("concealed"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let field = |value: &Value, key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    match content {
        Some(Value::String(text)) => Clip {
            text: Some(text.clone()),
            concealed,
            ..Clip::default()
        },
        // A number is not a string but is plainly meant as one. Refusing it
        // would fail on `Clipboard.copy(count)`, which people write.
        Some(Value::Number(number)) => Clip {
            text: Some(number.to_string()),
            concealed,
            ..Clip::default()
        },
        Some(value @ Value::Object(_)) => Clip {
            text: field(value, "text"),
            html: field(value, "html"),
            file: field(value, "file"),
            concealed,
        },
        _ => Clip {
            concealed,
            ..Clip::default()
        },
    }
}

/// Reads Raycast's `Alert.Options`.
///
/// The button labels are nested under `primaryAction` and `dismissAction`, and
/// a destructive action is marked on the primary one rather than on the alert.
fn alert_from(options: &Value) -> Alert {
    let text = |value: &Value, key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };

    let primary = options.get("primaryAction");
    let dismiss = options.get("dismissAction");

    Alert {
        // Never empty: a dialog with no text is a dialog nobody can answer.
        title: text(options, "title").unwrap_or_else(|| "Are you sure?".to_string()),
        message: text(options, "message"),
        primary: primary.and_then(|action| text(action, "title")),
        dismiss: dismiss.and_then(|action| text(action, "title")),
        destructive: primary
            .and_then(|action| action.get("style"))
            .and_then(Value::as_str)
            .map(|style| style.eq_ignore_ascii_case("destructive"))
            .unwrap_or(false),
    }
}

#[cfg(test)]
mod toast_buttons {
    use super::toast_actions;
    use serde_json::json;

    /// A toast with no buttons is the ordinary case and must stay quiet.
    #[test]
    fn a_toast_without_buttons_carries_an_empty_list() {
        assert_eq!(toast_actions(&json!({ "title": "Done" })), json!([]));
        assert_eq!(toast_actions(&json!({ "actions": null })), json!([]));
        // Not an array, which is a worker sending something malformed. The
        // message still gets through; only the buttons are lost.
        assert_eq!(toast_actions(&json!({ "actions": "Retry" })), json!([]));
    }

    /// A button the window could not press is not drawn.
    ///
    /// The extension declared `primaryAction` without an `onAction`, so no id
    /// was minted for it. Drawing it would put a button on screen that does
    /// nothing when pressed and says nothing about why.
    #[test]
    fn a_button_with_nothing_behind_it_is_dropped() {
        let both = json!({
            "actions": [
                { "title": "Retry", "handler": "h4" },
                { "title": "Ignore" },
                { "title": "Later", "handler": "" },
            ]
        });

        assert_eq!(
            toast_actions(&both),
            json!([{ "title": "Retry", "handler": "h4" }]),
        );
    }

    /// The chord travels with the button, because the window draws it.
    #[test]
    fn a_buttons_shortcut_is_carried_through_untouched() {
        let one = json!({
            "actions": [{
                "title": "Retry",
                "handler": "h9",
                "shortcut": { "modifiers": ["cmd"], "key": "r" },
            }]
        });

        assert_eq!(
            toast_actions(&one)[0]["shortcut"],
            json!({ "modifiers": ["cmd"], "key": "r" }),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_content_is_accepted_in_every_shape_extensions_use() {
        assert_eq!(
            clip_from(Some(&json!("plain")), None).text.as_deref(),
            Some("plain")
        );
        assert_eq!(
            clip_from(Some(&json!(42)), None).text.as_deref(),
            Some("42"),
            "a number is meant as text, not as a reason to fail"
        );

        let rich = clip_from(Some(&json!({"text": "hi", "html": "<b>hi</b>"})), None);
        assert_eq!(rich.text.as_deref(), Some("hi"));
        assert_eq!(rich.html.as_deref(), Some("<b>hi</b>"));

        assert_eq!(
            clip_from(Some(&json!({"file": "C:\\a.txt"})), None)
                .file
                .as_deref(),
            Some("C:\\a.txt")
        );
    }

    #[test]
    fn an_empty_field_is_treated_as_absent() {
        // `{text: ""}` is what a template literal produces when its value was
        // undefined, and writing an empty string over the clipboard is not
        // what the extension meant.
        let clip = clip_from(Some(&json!({"text": "", "html": "<b>x</b>"})), None);
        assert!(clip.text.is_none());
        assert_eq!(clip.html.as_deref(), Some("<b>x</b>"));
    }

    #[test]
    fn concealed_survives_from_the_options_object() {
        // The flag that decides whether a secret reaches clipboard history.
        let clip = clip_from(Some(&json!("hunter2")), Some(&json!({"concealed": true})));
        assert!(clip.concealed);

        assert!(!clip_from(Some(&json!("public")), None).concealed);
    }

    #[test]
    fn an_alert_reads_its_labels_out_of_the_nested_actions() {
        let alert = alert_from(&json!({
            "title": "Delete it?",
            "message": "This cannot be undone.",
            "primaryAction": { "title": "Delete", "style": "destructive" },
            "dismissAction": { "title": "Keep" },
        }));

        assert_eq!(alert.title, "Delete it?");
        assert_eq!(alert.message.as_deref(), Some("This cannot be undone."));
        assert_eq!(alert.primary.as_deref(), Some("Delete"));
        assert_eq!(alert.dismiss.as_deref(), Some("Keep"));
        assert!(alert.destructive);
    }

    #[test]
    fn an_alert_with_nothing_in_it_still_asks_a_question() {
        // A dialog whose title is the empty string is one nobody can answer.
        let alert = alert_from(&json!({}));
        assert!(!alert.title.is_empty());
        assert!(!alert.destructive);
    }
}
