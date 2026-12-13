//! Extension widgets running in the launcher's row: one background view session per shown
//! card, started when the row shows and the card is due, its render ops applied to the card's
//! own tree, and stopped five seconds after the row stops showing. A card keeps the last card
//! its runs drew while Flashrail runs, so a summon shows it at once.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use flashrail_core::exthost::api::UiEvent;
use flashrail_core::exthost::view::ViewTree;
use flashrail_core::widgets::card::{self, Card, NotACard};
use flashrail_core::widgets::installed::WidgetRecord;
use gpui_kit::{Context, InteractiveElement, IntoElement, ParentElement, Styled, Task};

use crate::ui::guard::polled;
use crate::ui::launcher::LauncherView;

/// Milliseconds since the Unix epoch now.
fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

/// How long runs outlive the row once it stops showing.
pub const GRACE: Duration = Duration::from_secs(5);

/// How long after one of its actions a widget's toasts, HUDs and window requests are its answer
/// to the person; outside it they come from a refresh, and are not shown.
pub const ANSWER_WINDOW: Duration = Duration::from_secs(10);

/// How long a run has to draw a complete card before it is stopped.
pub const RUN_TIMEOUT: Duration = Duration::from_secs(30);

/// What a card says when its run drew nothing complete in time.
pub const TIMED_OUT: &str = "Widget refresh timed out.";

/// One extension card's run and what it last drew.
#[derive(Default)]
pub struct CardRun {
    /// The live view session, once the host answered.
    pub session: Option<String>,
    /// A run was asked for and has not answered.
    pub starting: bool,
    pub tree: ViewTree,
    /// The card shown: the last complete one a run drew, or the last a run drew while none is.
    pub card: Option<Card>,
    /// The session whose render gave `card` its actions: handler ids mean nothing elsewhere.
    pub actions_from: Option<String>,
    /// The live session has drawn a complete card.
    pub drew_complete: bool,
    /// Why the card has no card, in the words it shows.
    pub failure: Option<String>,
    /// When a run last drew a complete card.
    pub checked_at: Option<Instant>,
    /// Enter was pressed before the card had actions: run the first once they arrive.
    pub press_waiting: bool,
    /// When one of the card's own actions was last run, or somebody pressed it to start a run.
    pub acted_at: Option<Instant>,
    /// What the card's quiet run wanted and could not ask for, as the card says it; cleared only
    /// when a run that may ask starts.
    pub needs: Option<String>,
    /// The live or starting run may ask for permissions.
    pub asked: bool,
    /// Enter landed while a quiet run was starting: let it ask once it answers.
    pub promote: bool,
    /// When this card was last kept on disk.
    pub saved_at: Option<Instant>,
    /// The last run ended without drawing a complete card.
    pub run_failed: bool,
    /// The ids of toasts shown in answer to an action, whose updates and hides still count.
    pub toasts: Vec<String>,
}

/// How often a live run's complete card is kept on disk again after its first.
pub const KEEP_EVERY: Duration = Duration::from_secs(30);

/// What a card says when its run wanted the permission `wanted` (in plain words).
pub fn needs_words(wanted: &str) -> String {
    if wanted.is_empty() {
        flashrail_core::widgets::installed::NEEDS_PERMISSION.to_string()
    } else {
        format!("Needs permission to {wanted}")
    }
}

/// The most pictures the row keeps decoded.
pub const PICTURES_KEPT: usize = 24;

/// A picture a card's icon names.
pub enum Picture {
    Pending,
    Loaded(std::sync::Arc<gpui_kit::Image>),
    Missing,
}

/// The extension widgets installed, and the runs of those in the row.
#[derive(Default)]
pub struct Runs {
    pub installed: Vec<WidgetRecord>,
    pub by_card: HashMap<String, CardRun>,
    pub grace: Option<Task<()>>,
    /// Pictures by [`picture_key`], oldest first in `picture_order`.
    pub pictures: HashMap<String, Picture>,
    pub picture_order: std::collections::VecDeque<String>,
}

/// Where the picture an icon names is kept: its address, or its asset within the card's
/// extension; `None` for icons drawn without a picture.
pub fn picture_key(card: &str, icon: &flashrail_core::exthost::view::ExtIcon) -> Option<String> {
    use flashrail_core::exthost::view::ExtIconKind;
    match &icon.kind {
        ExtIconKind::Image(src) => Some(src.clone()),
        ExtIconKind::Asset(name) => Some(format!("{card}#{name}")),
        _ => None,
    }
}

/// Whether `address` names a file on this machine, read as an extension's own picture is.
pub fn on_disk(address: &str) -> bool {
    address.as_bytes().get(1) == Some(&b':')
}

/// Every icon a card draws.
pub fn card_icons(card: &Card) -> Vec<&flashrail_core::exthost::view::ExtIcon> {
    use flashrail_core::widgets::card::Template;
    match &card.template {
        Template::Gauges { items, .. } => items.iter().filter_map(|g| g.icon.as_ref()).collect(),
        Template::List { items, .. } => items.iter().filter_map(|i| i.icon.as_ref()).collect(),
        _ => Vec::new(),
    }
}

impl Runs {
    /// The card whose run is `session`.
    pub fn card_of(&self, session: &str) -> Option<String> {
        self.by_card
            .iter()
            .find(|(_, run)| run.session.as_deref() == Some(session))
            .map(|(id, _)| id.clone())
    }

    /// Whether the card `id` should run now: it has never drawn a complete card, or its last is
    /// older than its interval, or it failed for a reason a new run may not repeat.
    pub fn due(&self, id: &str, now: Instant) -> bool {
        let Some(record) = flashrail_core::widgets::installed::find(&self.installed, id) else {
            return false;
        };
        let Some(run) = self.by_card.get(id) else {
            return true;
        };
        if run.session.is_some() || run.starting {
            return false;
        }
        match run.checked_at {
            None => true,
            Some(at) => now.duration_since(at) >= Duration::from_secs(record.interval_secs),
        }
    }
}

impl LauncherView {
    /// Shows the kept cards `kept` on the cards that have none yet, as checked when their run
    /// finished.
    pub(crate) fn take_kept_cards(
        &mut self,
        kept: Vec<(String, flashrail_core::widgets::saved::Saved)>,
        cx: &mut Context<Self>,
    ) {
        let light = self.colours.light;
        let now_ms = unix_ms();
        let mut shown = Vec::new();
        for (id, saved) in kept {
            let name = flashrail_core::widgets::installed::find(&self.widget_runs.installed, &id)
                .map(|record| record.title.clone())
                .unwrap_or_else(|| flashrail_core::widgets::row::title_of(&id));
            let run = self.widget_runs.by_card.entry(id.clone()).or_default();
            if run.card.is_some() || run.session.is_some() {
                continue;
            }
            let mut tree = ViewTree::new();
            if tree.apply_value(&saved.ops).is_err() {
                continue;
            }
            if let Ok(card) = card::of_tree(&tree, &name, light) {
                let age = Duration::from_millis(now_ms.saturating_sub(saved.checked_at_ms));
                run.checked_at = Instant::now().checked_sub(age);
                run.card = Some(card);
                run.tree = tree;
                shown.push(id);
            }
        }
        for id in shown {
            self.fetch_card_pictures(&id, cx);
        }
        self.fetch_own_pictures(cx);
    }

    /// Starts reading the own picture of every extension widget in the row.
    fn fetch_own_pictures(&mut self, cx: &mut Context<Self>) {
        for card in self.row_cards() {
            if let Some(own) = self.own_picture(&card.id) {
                if let Some(key) = picture_key(&card.id, &own) {
                    self.fetch_picture(key, own.kind, None, cx);
                }
            }
        }
    }

    /// The widget's own picture, which leads its card when the card brings none.
    pub(crate) fn own_picture(&self, id: &str) -> Option<flashrail_core::exthost::view::ExtIcon> {
        flashrail_core::widgets::installed::find(&self.widget_runs.installed, id)?.picture()
    }

    /// Starts a run for every extension card the showing row holds that is due, and cancels a
    /// pending stop.
    pub(crate) fn start_due_runs(&mut self, cx: &mut Context<Self>) {
        if !self.widgets.shown {
            return;
        }
        self.widget_runs.grace = None;
        let now = Instant::now();
        let due: Vec<String> = self
            .row_cards()
            .into_iter()
            .map(|card| card.id)
            .filter(|id| !flashrail_core::widgets::row::is_built_in(id))
            .filter(|id| self.widget_runs.due(id, now))
            .collect();
        for id in due {
            self.start_run(id, false, cx);
        }
    }

    /// Asks the brain for a run of the card `id`. A failure it showed gives way to "Loading…";
    /// a card waiting on setup is checked again (the brain answers at once while it still is).
    pub(crate) fn start_run(&mut self, id: String, asked: bool, cx: &mut Context<Self>) {
        let run = self.widget_runs.by_card.entry(id.clone()).or_default();
        if run.session.is_some() || run.starting {
            return;
        }
        run.starting = true;
        run.failure = None;
        run.asked = asked;
        if asked {
            run.needs = None;
            run.promote = false;
        }
        let answer = self.brain.run_widget(id.clone(), asked);
        cx.spawn(async move |view, cx| {
            polled("start a widget run", async move {
                let started = answer.await;
                let _ = view.update(cx, |view, cx| view.run_started(&id, started, cx));
            })
            .await
        })
        .detach();
    }

    fn run_started(&mut self, id: &str, started: Result<String, String>, cx: &mut Context<Self>) {
        let Some(run) = self.widget_runs.by_card.get_mut(id) else {
            if let Ok(session) = started {
                let _ = self.brain.unload_extension(session);
            }
            return;
        };
        run.starting = false;
        match started {
            Ok(session) => {
                if !self.widgets.shown && self.widget_runs.grace.is_none() {
                    let _ = self.brain.unload_extension(session);
                    return;
                }
                run.session = Some(session.clone());
                run.drew_complete = false;
                run.tree.reset();
                if std::mem::take(&mut run.promote) {
                    run.asked = true;
                    self.brain.widget_answering(session.clone());
                }
                self.time_out_run(id.to_string(), session.clone(), Instant::now(), cx);
                let early = self
                    .early_ext_events
                    .iter()
                    .position(|(s, _)| *s == session)
                    .map(|at| self.early_ext_events.remove(at).1)
                    .unwrap_or_default();
                for event in early {
                    self.widget_event(id, event, cx);
                }
            }
            Err(words) => {
                let pressed = std::mem::take(&mut run.press_waiting);
                run.failure = Some(words.clone());
                if pressed && run.card.is_some() {
                    self.status = words;
                }
            }
        }
        cx.notify();
    }

    /// Stops the run `session` of the card `id` if it has drawn no complete card since
    /// `started` once [`RUN_TIMEOUT`] has passed; a card with nothing drawn says so.
    fn time_out_run(&mut self, id: String, session: String, started: Instant, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            polled("a widget run's timeout", async move {
                cx.background_executor().timer(RUN_TIMEOUT).await;
                let _ = view.update(cx, |view, cx| {
                    let Some(run) = view.widget_runs.by_card.get_mut(&id) else {
                        return;
                    };
                    let finished = run.checked_at.is_some_and(|at| at >= started);
                    if run.session.as_deref() != Some(session.as_str()) || finished {
                        return;
                    }
                    run.session = None;
                    let pressed = std::mem::take(&mut run.press_waiting);
                    run.run_failed = true;
                    run.tree.reset();
                    if run.card.is_none() {
                        run.failure = Some(TIMED_OUT.to_string());
                    }
                    let _ = view.brain.unload_extension(session);
                    if pressed {
                        view.status = didnt_respond(&view.widget_runs.installed, &id);
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Handles `event` when it belongs to a widget run; answers whether it did.
    pub(crate) fn route_widget_event(&mut self, event: &UiEvent, session: &str, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.widget_runs.card_of(session) else {
            return false;
        };
        self.widget_event(&id, event.clone(), cx);
        true
    }

    fn widget_event(&mut self, id: &str, event: UiEvent, cx: &mut Context<Self>) {
        let answering = self
            .widget_runs
            .by_card
            .get(id)
            .and_then(|run| run.acted_at)
            .is_some_and(|at| cx.background_executor().now().saturating_duration_since(at) <= ANSWER_WINDOW);
        match &event {
            UiEvent::ShowToast { id: toast, message, .. }
                if toast == flashrail_core::exthost::NEEDS_PERMISSION =>
            {
                let Some(run) = self.widget_runs.by_card.get_mut(id) else {
                    return;
                };
                run.needs = Some(needs_words(message));
                if std::mem::take(&mut run.press_waiting) {
                    self.continue_with_permission(id, cx);
                }
                cx.notify();
                return;
            }
            UiEvent::ShowToast { id: toast, title, message, .. }
            | UiEvent::UpdateToast { id: toast, title, message, .. } => {
                let ours = self
                    .widget_runs
                    .by_card
                    .get(id)
                    .is_some_and(|run| run.toasts.contains(toast));
                if answering || ours {
                    if let Some(run) = self.widget_runs.by_card.get_mut(id) {
                        if !run.toasts.contains(toast) {
                            run.toasts.push(toast.clone());
                        }
                    }
                    self.status = if message.is_empty() {
                        title.clone()
                    } else {
                        format!("{title}: {message}")
                    };
                    cx.notify();
                }
                return;
            }
            UiEvent::ShowHud { text, .. } => {
                if answering {
                    self.status = text.clone();
                    cx.notify();
                }
                return;
            }
            UiEvent::HideToast { id: toast, .. } => {
                let ours = self.widget_runs.by_card.get_mut(id).is_some_and(|run| {
                    let had = run.toasts.contains(toast) || toast.is_empty();
                    run.toasts.retain(|shown| shown != toast && !toast.is_empty());
                    had
                });
                if answering || ours {
                    self.status.clear();
                    cx.notify();
                }
                return;
            }
            UiEvent::CloseMainWindow { .. } => {
                if answering {
                    self.hide_launcher();
                }
                return;
            }
            _ => {}
        }
        let light = self.colours.light;
        let name = flashrail_core::widgets::installed::find(&self.widget_runs.installed, id)
            .map(|record| record.title.clone())
            .unwrap_or_else(|| flashrail_core::widgets::row::title_of(id));
        let Some(run) = self.widget_runs.by_card.get_mut(id) else {
            return;
        };
        match event {
            UiEvent::Render { ops, .. } => {
                if let Err(why) = run.tree.apply_value(&ops) {
                    flashrail_core::say!("widget {id}: {why}");
                    return;
                }
                match card::of_tree(&run.tree, &name, light) {
                    Ok(drawn) => {
                        let complete = drawn.complete();
                        let keep = complete
                            && run.needs.is_none()
                            && (!run.drew_complete
                                || run.saved_at.is_none_or(|at| at.elapsed() >= KEEP_EVERY));
                        if keep {
                            run.saved_at = Some(Instant::now());
                            self.brain.save_card(
                                id.to_string(),
                                flashrail_core::widgets::saved::Saved {
                                    checked_at_ms: unix_ms(),
                                    ops: run.tree.to_ops(),
                                },
                            );
                        }
                        if complete {
                            run.checked_at = Some(Instant::now());
                            run.drew_complete = true;
                            run.run_failed = false;
                        }
                        run.failure = None;
                        let showing_complete = run.card.as_ref().is_some_and(Card::complete);
                        match run.card.as_mut() {
                            Some(shown) if showing_complete && !complete => {
                                shown.actions = drawn.actions;
                            }
                            _ => run.card = Some(drawn),
                        }
                        run.actions_from = run.session.clone();
                    }
                    Err(NotACard::Nothing) => {}
                    Err(other) => run.failure = Some(other.words()),
                }
                let ready = run.actions_from.is_some()
                    && run.actions_from == run.session
                    && run.card.as_ref().is_some_and(|c| !c.actions.is_empty());
                if run.press_waiting && ready {
                    run.press_waiting = false;
                    if self.focused_card_id().as_deref() == Some(id) {
                        if self.status == waiting_words(&self.widget_runs.installed, id) {
                            self.status.clear();
                        }
                        self.press_card(id, cx);
                    }
                }
                self.refresh_card_panel(id, cx);
                self.fetch_card_pictures(id, cx);
                self.arm_widgets_tick(cx);
                cx.notify();
            }
            UiEvent::Crashed { .. } => {
                run.session = None;
                run.starting = false;
                run.run_failed = true;
                let pressed = std::mem::take(&mut run.press_waiting);
                if run.card.is_none() {
                    run.failure = Some("Couldn't refresh".to_string());
                }
                if pressed {
                    self.status = didnt_respond(&self.widget_runs.installed, id);
                }
                cx.notify();
            }
            UiEvent::Closed { .. } => {
                run.session = None;
                run.press_waiting = false;
                cx.notify();
            }
            UiEvent::OpenPreferences {
                extension, command, ..
            } => {
                self.brain.open_settings(Some(
                    crate::ui::extension::preferences_deep_link(&extension, command.as_deref()),
                ));
            }
            _ => {}
        }
    }

    /// Starts reading every picture the card `id` names that is not kept yet: an address through
    /// the brain, an asset from the card's live run, a data address decoded at once.
    fn fetch_card_pictures(&mut self, id: &str, cx: &mut Context<Self>) {
        use flashrail_core::exthost::view::ExtIconKind;
        let Some(run) = self.widget_runs.by_card.get(id) else {
            return;
        };
        let session = run.session.clone();
        let wanted: Vec<(String, ExtIconKind)> = run
            .card
            .as_ref()
            .map(|card| {
                card_icons(card)
                    .into_iter()
                    .filter_map(|icon| Some((picture_key(id, icon)?, icon.kind.clone())))
                    .collect()
            })
            .unwrap_or_default();
        for (key, kind) in wanted {
            self.fetch_picture(key, kind, session.clone(), cx);
        }
    }

    /// Starts reading the picture `kind` names, unless it is kept under `key` already; an asset
    /// is read from the run `session`.
    fn fetch_picture(
        &mut self,
        key: String,
        kind: flashrail_core::exthost::view::ExtIconKind,
        session: Option<String>,
        cx: &mut Context<Self>,
    ) {
        use crate::ui::extension::icon::{decode_asset_image, decode_data_uri_image};
        use flashrail_core::exthost::view::ExtIconKind;
        if self.widget_runs.pictures.contains_key(&key) {
            return;
        }
        let kept = |image: Option<_>| image.map_or(Picture::Missing, Picture::Loaded);
        let answer = match (kind, session) {
            (ExtIconKind::Image(src), _) if src.to_ascii_lowercase().starts_with("data:") => {
                self.keep_picture(key, kept(decode_data_uri_image(&src)));
                return;
            }
            (ExtIconKind::Image(src), _) if on_disk(&src) => {
                let read = self.brain.icon(src);
                Box::pin(async move { Ok(read.await?.map(|png| (png, "png".to_string()))) })
            }
            (ExtIconKind::Image(src), _) => self.brain.extension_remote_image(src),
            (ExtIconKind::Asset(name), Some(session)) => {
                self.brain.extension_asset_raw(session, name)
            }
            _ => return,
        };
        self.keep_picture(key.clone(), Picture::Pending);
        cx.spawn(async move |view, cx| {
            polled("a widget card's picture", async move {
                let read = answer.await.ok().flatten();
                let _ = view.update(cx, |view, cx| {
                    let image = read.and_then(|(bytes, kind)| decode_asset_image(bytes, &kind));
                    view.keep_picture(key, kept(image));
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Keeps `picture` under `key`, letting the oldest go past [`PICTURES_KEPT`].
    fn keep_picture(&mut self, key: String, picture: Picture) {
        let runs = &mut self.widget_runs;
        if !runs.pictures.contains_key(&key) {
            runs.picture_order.push_back(key.clone());
        }
        if let Some(Picture::Loaded(old)) = runs.pictures.insert(key, picture) {
            self.ext_images_to_drop.push(old);
        }
        while runs.pictures.len() > PICTURES_KEPT {
            let Some(oldest) = runs.picture_order.pop_front() else {
                break;
            };
            if let Some(Picture::Loaded(old)) = runs.pictures.remove(&oldest) {
                self.ext_images_to_drop.push(old);
            }
        }
    }

    /// The icon `icon` of the card `id` drawn `size` across: a Raycast glyph at once, a picture
    /// once it has been read (with its tint and mask), nothing while it has not.
    pub(crate) fn card_icon(
        &self,
        id: &str,
        icon: &flashrail_core::exthost::view::ExtIcon,
        size: f32,
        icons: &std::cell::RefCell<crate::ui::icons::Icons>,
    ) -> Option<gpui_kit::AnyElement> {
        use crate::ui::extension::icon::{render_ext_icon_resolved, ResolvedIconAsset};
        use flashrail_core::exthost::view::ExtIconKind;
        let glyph_fallback = icon.fallback.as_deref().is_some_and(|fallback| {
            !matches!(fallback.kind, ExtIconKind::Image(_) | ExtIconKind::Asset(_))
        });
        let key = picture_key(id, icon);
        let asset = match (&key, self.card_picture(id, icon)) {
            (None, _) => ResolvedIconAsset::None,
            (Some(_), Some(picture)) => ResolvedIconAsset::Loaded(picture),
            (Some(_), None) if glyph_fallback => ResolvedIconAsset::None,
            (Some(key), None) => {
                let missing = matches!(self.widget_runs.pictures.get(key), Some(Picture::Missing));
                return (!missing).then(|| {
                    gpui_kit::div()
                        .size(gpui_kit::px(size))
                        .flex_none()
                        .debug_selector(|| "card-icon-pending".to_string())
                        .into_any_element()
                });
            }
        };
        let mut icons = icons.try_borrow_mut().ok()?;
        let drawn = render_ext_icon_resolved(icon, size, "", asset, &mut icons, &self.colours);
        Some(
            gpui_kit::div()
                .debug_selector(|| "card-icon".to_string())
                .child(drawn)
                .into_any_element(),
        )
    }

    /// The picture the icon `icon` of the card `id` names, once read.
    pub(crate) fn card_picture(
        &self,
        id: &str,
        icon: &flashrail_core::exthost::view::ExtIcon,
    ) -> Option<std::sync::Arc<gpui_kit::Image>> {
        match self.widget_runs.pictures.get(&picture_key(id, icon)?)? {
            Picture::Loaded(image) => Some(image.clone()),
            _ => None,
        }
    }

    /// Notices the row stopping: the runs stop once it has not shown again for [`GRACE`].
    pub(crate) fn stop_runs_after_grace(&mut self, cx: &mut Context<Self>) {
        if self.widget_runs.by_card.values().all(|run| run.session.is_none() && !run.starting) {
            return;
        }
        for run in self.widget_runs.by_card.values_mut() {
            run.press_waiting = false;
        }
        let task = cx.spawn(async move |view, cx| {
            polled("stop widget runs", async move {
                cx.background_executor().timer(GRACE).await;
                let _ = view.update(cx, |view, cx| {
                    if view.widgets.shown {
                        return;
                    }
                    view.stop_runs();
                    cx.notify();
                });
            })
            .await
        });
        self.widget_runs.grace = Some(task);
    }

    /// Ends every widget run now.
    pub(crate) fn stop_runs(&mut self) {
        self.widget_runs.grace = None;
        for run in self.widget_runs.by_card.values_mut() {
            run.press_waiting = false;
            if run.session.is_some() && !run.drew_complete {
                continue;
            }
            if let Some(session) = run.session.take() {
                let _ = self.brain.unload_extension(session);
            }
            run.tree.reset();
        }
    }

    /// Ends the run of the card `id` and forgets it: the card left the row.
    pub(crate) fn forget_run(&mut self, id: &str) {
        if let Some(run) = self.widget_runs.by_card.remove(id) {
            if let Some(session) = run.session {
                let _ = self.brain.unload_extension(session);
            }
        }
    }

    /// The id of the card that has the keyboard.
    pub(crate) fn focused_card_id(&self) -> Option<String> {
        let at = self.card_focused()?;
        self.row_cards().get(at).map(|card| card.id.clone())
    }

    /// Starts the focused extension card's run when it has none, so Enter finds it warm.
    pub(crate) fn warm_focused_card(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.focused_card_id() else {
            return;
        };
        if flashrail_core::widgets::row::is_built_in(&id) {
            return;
        }
        let failed = self
            .widget_runs
            .by_card
            .get(&id)
            .is_some_and(|run| run.failure.is_some());
        if !failed {
            self.start_run(id, false, cx);
        }
    }

    /// What the extension card `id` shows now.
    pub fn card_shown(&self, id: &str) -> crate::ui::cards::Shown<'_> {
        let title = flashrail_core::widgets::installed::find(&self.widget_runs.installed, id)
            .map_or("Widget", |record| record.title.as_str());
        match self.widget_runs.by_card.get(id) {
            Some(CardRun {
                needs: Some(words),
                ..
            }) => crate::ui::cards::Shown::Failed { title, words },
            Some(CardRun {
                failure: Some(words),
                ..
            }) if words == flashrail_core::widgets::installed::SETUP => {
                crate::ui::cards::Shown::Failed { title, words }
            }
            Some(CardRun {
                card: Some(drawn),
                session,
                ..
            }) => crate::ui::cards::Shown::Card {
                card: drawn,
                live: session.is_some(),
            },
            Some(CardRun {
                failure: Some(words),
                ..
            }) => crate::ui::cards::Shown::Failed { title, words },
            _ => crate::ui::cards::Shown::Starting { title },
        }
    }

    /// Whether a shown extension card draws a reading that moves each second: a running timer or
    /// a song playing.
    pub(crate) fn runs_tick_each_second(&self) -> bool {
        use flashrail_core::widgets::card::Template;
        self.widgets.shown
            && self.widget_runs.by_card.values().any(|run| {
                run.card.as_ref().is_some_and(|c| match &c.template {
                    Template::Timer(t) => t.paused_at.is_none(),
                    Template::Media(m) => m.playing,
                    _ => false,
                })
            })
    }

    /// Enter on the extension card `id`: its first action, once the run has drawn one; a card
    /// waiting on setup opens the widget's preferences.
    pub(crate) fn press_card(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some((extension, widget)) = flashrail_core::widgets::row::extension_of(id) else {
            return;
        };
        let (extension, widget) = (extension.to_string(), widget.to_string());
        let run = self.widget_runs.by_card.entry(id.to_string()).or_default();
        if run.failure.as_deref() == Some(flashrail_core::widgets::installed::SETUP) {
            self.brain.open_settings(Some(crate::ui::extension::preferences_deep_link(
                &extension,
                Some(&widget),
            )));
            return;
        }
        if run.needs.is_some() {
            self.continue_with_permission(id, cx);
            return;
        }
        let first = run
            .card
            .as_ref()
            .filter(|_| run.actions_from.is_some() && run.actions_from == run.session)
            .and_then(|c| c.actions.first().cloned());
        match (run.session.clone(), first) {
            (Some(session), Some(action)) => self.run_card_entry(session, action, cx),
            (session, _) => {
                run.press_waiting = true;
                run.acted_at = Some(cx.background_executor().now());
                match session {
                    Some(session) if !run.asked => {
                        run.asked = true;
                        self.brain.widget_answering(session);
                    }
                    Some(_) => {}
                    None if run.starting && !run.asked => run.promote = true,
                    None => self.start_run(id.to_string(), true, cx),
                }
                if self
                    .widget_runs
                    .by_card
                    .get(id)
                    .is_some_and(|run| run.card.is_some())
                {
                    self.status = waiting_words(&self.widget_runs.installed, id);
                }
                cx.notify();
            }
        }
    }

    /// Ends the card `id`'s quiet run and starts one that may ask for what it wanted.
    fn continue_with_permission(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(run) = self.widget_runs.by_card.get_mut(id) else {
            return;
        };
        if let Some(session) = run.session.take() {
            let _ = self.brain.unload_extension(session);
        }
        run.starting = false;
        run.acted_at = Some(cx.background_executor().now());
        self.start_run(id.to_string(), true, cx);
    }

    /// The first installed widget of `extension` that is not in the row.
    pub(crate) fn widget_to_add(&self, extension: &str) -> Option<WidgetRecord> {
        let row = self.widgets.prefs.row_or_pins();
        self.widget_runs
            .installed
            .iter()
            .find(|record| record.extension == extension && !row.iter().any(|card| card.id == record.id))
            .cloned()
    }

    /// Whether any widget of `extension` is in the row.
    pub(crate) fn widget_in_row(&self, extension: &str) -> bool {
        self.widgets.prefs.row_or_pins().iter().any(|card| {
            flashrail_core::widgets::row::extension_of(&card.id).is_some_and(|(of, _)| of == extension)
        })
    }

    /// Puts the widget `record` in the row, and says it did or why it could not.
    pub(crate) fn add_widget_to_row(&mut self, record: WidgetRecord, cx: &mut Context<Self>) {
        let answer = self
            .brain
            .change_card(flashrail_core::widgets::row::RowChange::Place(record.id.clone()));
        cx.spawn(async move |view, cx| {
            polled("add a widget to the row", async move {
                let changed = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match changed {
                        Ok(widgets) => {
                            view.widgets.prefs = widgets;
                            view.status = format!("Added {} to the launcher", record.title);
                        }
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// Whether the card `id` shows a card older than twice its interval whose last run failed.
    pub fn card_stale(&self, id: &str) -> bool {
        let Some(record) = flashrail_core::widgets::installed::find(&self.widget_runs.installed, id)
        else {
            return false;
        };
        self.widget_runs.by_card.get(id).is_some_and(|run| {
            run.run_failed
                && run.card.is_some()
                && run.checked_at.is_some_and(|at| {
                    at.elapsed() >= Duration::from_secs(record.interval_secs.saturating_mul(2))
                })
        })
    }

    /// Runs one of a card's own actions in its live session.
    pub(crate) fn run_card_entry(
        &mut self,
        session: String,
        action: flashrail_core::exthost::view::ActionEntry,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = self.widget_runs.card_of(&session) {
            if let Some(run) = self.widget_runs.by_card.get_mut(&id) {
                run.acted_at = Some(cx.background_executor().now());
            }
        }
        let answer = match action.handler.clone() {
            Some(handler) => {
                let ans = self.brain.activate_handler(session, handler, None);
                cx.spawn(async move |view, cx| {
                    polled("a widget action", async move {
                        if let Err(why) = ans.await {
                            let _ = view.update(cx, |view, cx| {
                                view.status = why;
                                cx.notify();
                            });
                        }
                    })
                    .await
                })
                .detach();
                return;
            }
            None => self.brain.perform_builtin(
                session,
                action.tag.clone(),
                serde_json::Value::Object(action.props.clone()),
            ),
        };
        cx.spawn(async move |view, cx| {
            polled("a widget action", async move {
                let done = answer.await;
                let _ = view.update(cx, |view, cx| {
                    match done {
                        Ok(words) if !words.is_empty() => view.status = words,
                        Ok(_) => {}
                        Err(why) => view.status = why,
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// What Enter does on the focused card, in the capsule's words.
    pub(crate) fn card_enter_words(&self) -> std::borrow::Cow<'static, str> {
        use std::borrow::Cow;
        let Some(card) = self.card_focused().and_then(|at| self.row_cards().get(at).cloned())
        else {
            return Cow::Borrowed("Open");
        };
        if let Some(track) = self.plays(&card.id) {
            return Cow::Borrowed(if track.playing { "Pause" } else { "Play" });
        }
        if flashrail_core::widgets::row::is_built_in(&card.id) {
            return Cow::Borrowed(flashrail_core::widgets::row::CardAction::Configure.title());
        }
        let run = self.widget_runs.by_card.get(&card.id);
        if run.is_some_and(|r| r.needs.is_some()) {
            return Cow::Borrowed("Review Permission");
        }
        match run.and_then(|r| r.failure.as_deref()) {
            Some(flashrail_core::widgets::installed::SETUP) => {
                return Cow::Borrowed("Set Up Extension")
            }
            Some(_) if run.is_some_and(|r| r.card.is_none()) => return Cow::Borrowed("Try Again"),
            _ => {}
        }
        match run
            .and_then(|r| r.card.as_ref())
            .and_then(|c| c.actions.first())
        {
            Some(action) => Cow::Owned(action.title.clone()),
            None => Cow::Borrowed("Open"),
        }
    }

    /// The live actions of the extension card `id`, for its action panel.
    pub(crate) fn card_entries(&self, id: &str) -> Vec<flashrail_core::exthost::view::ActionEntry> {
        self.widget_runs
            .by_card
            .get(id)
            .filter(|run| run.session.is_some() && run.actions_from == run.session)
            .and_then(|run| run.card.as_ref())
            .map(|c| c.actions.iter().filter(|a| a.is_runnable()).cloned().collect())
            .unwrap_or_default()
    }
}

/// The title of the widget `id`, as the row names it.
fn widget_title(installed: &[WidgetRecord], id: &str) -> String {
    flashrail_core::widgets::installed::find(installed, id)
        .map(|record| record.title.clone())
        .unwrap_or_else(|| flashrail_core::widgets::row::title_of(id))
}

/// What the status line says while Enter waits on the card `id`'s run.
fn waiting_words(installed: &[WidgetRecord], id: &str) -> String {
    flashrail_core::launcher::footer::opening(&widget_title(installed, id))
}

/// What the status line says when the run Enter waited on ended without answering.
fn didnt_respond(installed: &[WidgetRecord], id: &str) -> String {
    format!("{} didn't respond. Try again.", widget_title(installed, id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, interval_secs: u64) -> WidgetRecord {
        let (extension, name) = flashrail_core::widgets::row::extension_of(id).unwrap();
        WidgetRecord {
            id: id.to_string(),
            extension: extension.to_string(),
            name: name.to_string(),
            interval_secs,
            ..WidgetRecord::default()
        }
    }

    #[test]
    fn a_card_is_due_until_it_draws_then_again_after_its_interval() {
        let id = "ext:pokedex/random";
        let mut runs = Runs {
            installed: vec![record(id, 60)],
            ..Runs::default()
        };
        let now = Instant::now();
        assert!(runs.due(id, now), "never run");
        assert!(!runs.due("ext:other/x", now), "not installed");
        runs.by_card.insert(
            id.to_string(),
            CardRun {
                checked_at: Some(now),
                ..CardRun::default()
            },
        );
        assert!(!runs.due(id, now + Duration::from_secs(59)));
        assert!(runs.due(id, now + Duration::from_secs(60)));
        runs.by_card.get_mut(id).unwrap().session = Some("s1".into());
        assert!(!runs.due(id, now + Duration::from_secs(600)), "already running");
        assert_eq!(runs.card_of("s1").as_deref(), Some(id));
    }

    #[test]
    fn a_card_waiting_on_setup_is_checked_again_when_the_row_shows() {
        let id = "ext:github/notifications";
        let mut runs = Runs {
            installed: vec![record(id, 60)],
            ..Runs::default()
        };
        runs.by_card.insert(
            id.to_string(),
            CardRun {
                failure: Some(flashrail_core::widgets::installed::SETUP.to_string()),
                ..CardRun::default()
            },
        );
        assert!(runs.due(id, Instant::now()), "the brain says again whether it is set up");
    }
}
