//! Native GPUI Raycast extension view host (`LauncherMode::Extension`) and
//! runtime capability approval card (`AiAsking`).

pub mod detail;
pub mod form;
pub mod grid;
pub mod icon;
pub mod list;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::ai::approval::Asking;
use flashrail_core::exthost::api::UiEvent;
use flashrail_core::exthost::view::{
    collect_actions, dropdown_of, empty_view_node_of, find_action_for, form_fields_of,
    form_link_accessory_of, grid_aspect_ratio, grid_columns, items_of, pagination_of, prop_str,
    root_kind, rows_of, search_props, shortcut_keys, toast_actions, ActionEntry, DropdownOption,
    DropdownSpec, ExtIcon, ExtIconKind, FlatRow, FormFieldKind, NodeId, RootKind, ViewTree,
    THROTTLE_MS,
};
use flashrail_core::launcher::enter::ExtensionLaunch;
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::launcher::question::{self, Button, CardStep};
use flashrail_core::navigation::Move;
use flashrail_core::questions::Answer as CardAnswer;
use gpui_kit::base::input::{InputState, TextareaState};
use gpui_kit::{
    div, hsla, point, prelude::*, px, rgb, AnyElement, BoxShadow, ClickEvent, Context, Entity,
    FocusHandle, FontWeight, Hsla, Image, MouseButton, MouseDownEvent, Role, ScrollHandle,
    Subscription, Window,
};
use serde_json::{json, Map, Value};

use crate::ui::extension::grid::{ensure_grid_item_visible, grid_step_vertical};
use crate::ui::extension::icon::{
    decode_asset_image, decode_data_uri_image, render_ext_icon_resolved, render_phosphor_mark,
    ResolvedIconAsset,
};
use crate::ui::extension::list::ensure_list_item_visible;
use crate::ui::foot;
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{
    chord_caps, popover_shadow, LauncherMode, LauncherView, RowColours, SEARCH_HEIGHT,
};

const HUD_DURATION: Duration = Duration::from_millis(2200);
const NOTICE_DURATION: Duration = Duration::from_millis(3000);
const REMOTE_RETRY_COOLDOWN: Duration = Duration::from_secs(15);
const IMAGE_CACHE_CAP: usize = 256;
const CONFIGURE_ACTION_ID: i64 = i64::MIN + 1;
const DEFAULT_DROPDOWN_STORE_KEY: &str = "searchBarAccessory";

#[derive(Debug, Clone)]
pub struct ActiveToast {
    pub id: String,
    pub title: String,
    pub message: String,
    pub style: String,
    pub actions: Vec<ActionEntry>,
}

pub enum AssetSlot {
    Pending,
    Loaded(Arc<Image>),
    TransientFail(Instant),
    Missing,
}

pub struct PermissionAskState {
    pub asking: Asking,
    pub card: question::Card,
    pub hovered_allow: Option<bool>,
    pub settle_gen: u64,
}

pub struct ExtensionState {
    pub session: String,
    pub title: String,
    pub extension_title: String,
    pub extension: String,
    pub command: String,
    pub tree: ViewTree,
    pub version: u64,
    pub query: String,
    pub selected: usize,
    pub scroll_top: f32,
    pub viewport: f32,
    pub across: f32,
    pub nav_depth: u64,
    pub nav_pop: Option<String>,
    pub crashed: Option<String>,
    pub status_notice: Option<String>,
    pub status_notice_is_error: bool,
    pub status_notice_gen: u64,
    pub toast: Option<ActiveToast>,
    pub hud: Option<String>,
    pub hud_gen: u64,

    pub actions_open: bool,
    pub action_filter: String,
    pub action_selected: usize,
    pub action_submenu_stack: Vec<String>,
    pub action_scroll: ScrollHandle,
    pub hovered_action: Option<usize>,
    pub hovered_item: Option<usize>,

    pub dropdown_open: bool,
    pub dropdown_filter: String,
    pub dropdown_selected: usize,
    pub dropdown_value: Option<String>,
    pub dropdown_announced: HashSet<NodeId>,
    pub dropdown_scroll: ScrollHandle,
    pub hovered_dropdown: Option<usize>,

    pub search_last_sent: Option<Instant>,
    pub search_pending_gen: u64,
    pub search_trailing: Option<(String, String)>,
    pub adopted_query: Option<String>,
    pub pending_field_sync: Option<String>,
    pub pending_placeholder_sync: Option<String>,
    pub pending_focus_search: bool,
    pub last_placeholder: String,

    pub pagination_asked_at: Option<usize>,

    pub stored_fields: Map<String, Value>,
    pub form_values: Map<String, Value>,
    pub form_synced_controlled: HashMap<String, Value>,
    pub form_tag_cursor: HashMap<String, usize>,
    pub form_inputs: HashMap<String, Entity<InputState>>,
    pub form_areas: HashMap<String, Entity<TextareaState>>,
    pub form_subs: HashMap<String, Subscription>,
    pub form_password_shown: HashSet<String>,
    pub form_open_dropdown: Option<String>,
    pub form_dropdown_selected: usize,
    pub form_dropdown_filter: String,
    pub form_dropdown_scroll: ScrollHandle,
    pub hovered_form_dropdown: Option<usize>,
    pub form_dropdown_reveal_pending: bool,
    pub form_autofocused: bool,
    pub form_focus: FocusHandle,
    pub form_focus_index: usize,
    pub form_suppress_change: bool,
    pub picking_files: bool,
    pub preserve_across_picker_summon: bool,

    pub detail_scroll: ScrollHandle,
    pub meta_scroll: ScrollHandle,
    pub form_scroll: ScrollHandle,

    pub loading_started: Option<Instant>,
    pub assets: HashMap<String, AssetSlot>,
    pub asset_order: VecDeque<String>,
    pub remote_images: HashMap<String, AssetSlot>,
    pub remote_image_order: VecDeque<String>,
    pub data_uris: HashMap<String, Option<Arc<Image>>>,
    pub data_uri_order: VecDeque<String>,
}

impl ExtensionState {
    pub fn new(launch: ExtensionLaunch, form_focus: FocusHandle) -> Self {
        let placeholder = format!("Search {}...", launch.title);
        Self {
            session: launch.session,
            title: launch.title,
            extension_title: launch.extension_title,
            extension: launch.extension,
            command: launch.command,
            tree: ViewTree::new(),
            version: 0,
            query: String::new(),
            selected: 0,
            scroll_top: 0.0,
            viewport: 420.0,
            across: 750.0,
            nav_depth: 1,
            nav_pop: None,
            crashed: None,
            status_notice: None,
            status_notice_is_error: false,
            status_notice_gen: 0,
            toast: None,
            hud: None,
            hud_gen: 0,
            actions_open: false,
            action_filter: String::new(),
            action_selected: 0,
            action_submenu_stack: Vec::new(),
            action_scroll: ScrollHandle::new(),
            hovered_action: None,
            hovered_item: None,
            dropdown_open: false,
            dropdown_filter: String::new(),
            dropdown_selected: 0,
            dropdown_value: None,
            dropdown_announced: HashSet::new(),
            dropdown_scroll: ScrollHandle::new(),
            hovered_dropdown: None,
            search_last_sent: None,
            search_pending_gen: 0,
            search_trailing: None,
            adopted_query: None,
            pending_field_sync: None,
            pending_placeholder_sync: None,
            pending_focus_search: false,
            last_placeholder: placeholder,
            pagination_asked_at: None,
            stored_fields: launch.stored_fields,
            form_values: Map::new(),
            form_synced_controlled: HashMap::new(),
            form_tag_cursor: HashMap::new(),
            form_inputs: HashMap::new(),
            form_areas: HashMap::new(),
            form_subs: HashMap::new(),
            form_password_shown: HashSet::new(),
            form_open_dropdown: None,
            form_dropdown_selected: 0,
            form_dropdown_filter: String::new(),
            form_dropdown_scroll: ScrollHandle::new(),
            hovered_form_dropdown: None,
            form_dropdown_reveal_pending: false,
            form_autofocused: false,
            form_focus,
            form_focus_index: 0,
            form_suppress_change: false,
            picking_files: false,
            preserve_across_picker_summon: false,
            detail_scroll: ScrollHandle::new(),
            meta_scroll: ScrollHandle::new(),
            form_scroll: ScrollHandle::new(),
            loading_started: None,
            assets: HashMap::new(),
            asset_order: VecDeque::new(),
            remote_images: HashMap::new(),
            remote_image_order: VecDeque::new(),
            data_uris: HashMap::new(),
            data_uri_order: VecDeque::new(),
        }
    }

    pub fn root_kind(&self) -> Option<RootKind> {
        self.tree.top().map(root_kind)
    }

    pub fn static_header_title(&self) -> Option<String> {
        if self.crashed.is_some() {
            return Some(self.title.clone());
        }
        let top = self.tree.top()?;
        match root_kind(top) {
            RootKind::Detail | RootKind::Form | RootKind::Unknown(_) => {
                let nav = prop_str(top, "navigationTitle");
                Some(if nav.is_empty() {
                    self.title.clone()
                } else {
                    nav
                })
            }
            RootKind::List | RootKind::Grid => None,
        }
    }

    pub fn visible_rows(&self) -> Vec<FlatRow> {
        let Some(top) = self.tree.top() else {
            return Vec::new();
        };
        let sp = search_props(Some(top));
        let narrow = if sp.filtering { self.query.as_str() } else { "" };
        rows_of(&self.tree, top, narrow)
    }

    pub fn active_actions(&self) -> Vec<ActionEntry> {
        let Some(top) = self.tree.top() else {
            return Vec::new();
        };
        let mut actions = match root_kind(top) {
            RootKind::List | RootKind::Grid => {
                let rows = self.visible_rows();
                let items = items_of(&rows);
                if let Some(item_id) = items.get(self.selected).copied() {
                    let from_item = self
                        .tree
                        .element(item_id)
                        .map(|n| collect_actions(&self.tree, n))
                        .unwrap_or_default();
                    if !from_item.is_empty() {
                        from_item
                    } else {
                        collect_actions(&self.tree, top)
                    }
                } else if let Some(ev) = empty_view_node_of(&self.tree, top) {
                    let from_ev = collect_actions(&self.tree, ev);
                    if !from_ev.is_empty() {
                        from_ev
                    } else {
                        collect_actions(&self.tree, top)
                    }
                } else {
                    collect_actions(&self.tree, top)
                }
            }
            RootKind::Detail | RootKind::Form | RootKind::Unknown(_) => {
                collect_actions(&self.tree, top)
            }
        };
        if let Some(toast) = &self.toast {
            for act in &toast.actions {
                if !actions.iter().any(|existing| existing.id == act.id) {
                    actions.push(act.clone());
                }
            }
        }
        actions
    }

    pub fn panel_entries(&self) -> Vec<ActionEntry> {
        let mut base = self.active_actions();
        if !self.extension.is_empty() {
            base.push(ActionEntry {
                id: CONFIGURE_ACTION_ID,
                title: "Configure Extension".to_string(),
                handler: None,
                section: Some("Extension".to_string()),
                destructive: false,
                shortcut: Some(flashrail_core::exthost::view::ExtShortcut {
                    modifiers: vec!["ctrl".to_string()],
                    key: ",".to_string(),
                }),
                tag: "FlashRail.ConfigureExtension".to_string(),
                props: Map::new(),
                submenu: Vec::new(),
            });
        }
        let mut current = base;
        for title in &self.action_submenu_stack {
            if let Some(found) = current.iter().find(|e| &e.title == title && !e.submenu.is_empty())
            {
                current = found.submenu.clone();
            } else {
                break;
            }
        }
        let needle = self.action_filter.trim().to_lowercase();
        if needle.is_empty() {
            current
        } else {
            current
                .into_iter()
                .filter(|e| e.title.to_lowercase().contains(&needle))
                .collect()
        }
    }

    pub fn current_dropdown(&self, light: bool) -> Option<DropdownSpec> {
        let top = self.tree.top()?;
        dropdown_of(&self.tree, top, light)
    }

    pub fn drain_images_into(&mut self, sink: &mut Vec<Arc<Image>>) {
        self.asset_order.clear();
        for (_, slot) in self.assets.drain() {
            if let AssetSlot::Loaded(img) = slot {
                sink.push(img);
            }
        }
        self.remote_image_order.clear();
        for (_, slot) in self.remote_images.drain() {
            if let AssetSlot::Loaded(img) = slot {
                sink.push(img);
            }
        }
        self.data_uri_order.clear();
        for (_, maybe) in self.data_uris.drain() {
            if let Some(img) = maybe {
                sink.push(img);
            }
        }
    }
}

fn event_session(ev: &UiEvent) -> &str {
    match ev {
        UiEvent::Render { session, .. }
        | UiEvent::ShowToast { session, .. }
        | UiEvent::UpdateToast { session, .. }
        | UiEvent::HideToast { session, .. }
        | UiEvent::ShowHud { session, .. }
        | UiEvent::SetSearchText { session, .. }
        | UiEvent::Navigation { session, .. }
        | UiEvent::PopToRoot { session }
        | UiEvent::CloseMainWindow { session }
        | UiEvent::OpenPreferences { session, .. }
        | UiEvent::Crashed { session, .. }
        | UiEvent::Closed { session, .. }
        | UiEvent::LaunchCommand { session, .. } => session,
    }
}

pub(crate) fn preferences_deep_link(extension: &str, command: Option<&str>) -> String {
    match command.filter(|c| !c.is_empty()) {
        Some(cmd) => format!("extensions:{extension}:{cmd}"),
        None => format!("extensions:{extension}"),
    }
}

fn builtin_callback_arg(tag: &str, props: &Map<String, Value>) -> Option<Value> {
    match tag {
        "Action.CopyToClipboard" | "Action.Paste" => props.get("content").cloned().map(|v| json!([v])),
        "Action.OpenInBrowser" => props
            .get("url")
            .or_else(|| props.get("target"))
            .cloned()
            .map(|v| json!([v])),
        "Action.Open" => props
            .get("target")
            .or_else(|| props.get("url"))
            .cloned()
            .map(|v| json!([v])),
        "Action.ShowInFinder" => props.get("path").cloned().map(|v| json!([v])),
        "Action.Trash" => props.get("paths").cloned().map(|v| json!([v])),
        _ => None,
    }
}

pub(super) fn scroll_handle_to_index(
    handle: &ScrollHandle,
    idx: usize,
    row_h: f32,
    viewport_h: f32,
) {
    let top = idx as f32 * row_h;
    let bottom = top + row_h;
    let cur = -f32::from(handle.offset().y);
    let max_y = f32::from(handle.max_offset().y).max(0.0);
    if top < cur {
        handle.set_offset(point(px(0.0), px(-top.clamp(0.0, max_y))));
    } else if bottom > cur + viewport_h {
        let next = (bottom - viewport_h).clamp(0.0, max_y);
        handle.set_offset(point(px(0.0), px(-next)));
    }
}

impl LauncherView {
    /// `launchCommand`: opens `name`, a command of `extension`, with what it was handed, as
    /// the extension's own screen; a command with no view says what it did in the foot.
    pub(crate) fn launch_from_extension(
        &mut self,
        extension: String,
        name: String,
        given: flashrail_core::actions::Given,
        cx: &mut Context<Self>,
    ) {
        let answer = self.brain.launch_with(extension, name, given);
        cx.spawn(async move |view, cx| {
            crate::ui::guard::polled("a command an extension opened", async move {
                let said = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    match said {
                        Ok(launched) if launched.mode == "view" && !launched.session.is_empty() => {
                            view.open_extension(
                                flashrail_core::launcher::enter::ExtensionLaunch {
                                    session: launched.session,
                                    title: launched.title,
                                    extension_title: launched.extension_title,
                                    extension: launched.extension,
                                    command: launched.command,
                                    stored_fields: launched.stored_fields,
                                },
                                window,
                                cx,
                            );
                            return;
                        }
                        Ok(launched) if !launched.message.is_empty() => {
                            view.status = launched.message;
                        }
                        Ok(_) => {}
                        Err(why) => {
                            view.status = flashrail_core::launcher::footer::sentence(&why);
                        }
                    }
                    cx.notify();
                });
            })
            .await;
        })
        .detach();
    }

    pub fn open_extension(
        &mut self,
        launch: ExtensionLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        let session = launch.session.clone();
        let placeholder = format!("Search {}...", launch.title);
        let state = ExtensionState::new(launch, cx.focus_handle());
        self.mode = LauncherMode::Extension(Box::new(state));
        self.status.clear();
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(placeholder, window, cx);
            field.focus(window, cx);
        });
        if let Some(pos) = self
            .early_ext_events
            .iter()
            .position(|(s, _)| s == &session)
        {
            let (_, buffered) = self.early_ext_events.remove(pos);
            for ev in buffered {
                self.extension_ui_event(ev, cx);
            }
        }
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn extension_leave(
        &mut self,
        unload: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session = match &mut self.mode {
            LauncherMode::Extension(ext) => {
                ext.drain_images_into(&mut self.ext_images_to_drop);
                ext.session.clone()
            }
            _ => return,
        };
        self.flush_ext_images(window, cx);
        if unload {
            let ans = self.brain.unload_extension(session);
            cx.spawn(async move |_, _| {
                polled("unload extension session", async move {
                    let _ = ans.await;
                })
                .await
            })
            .detach();
        }
    }

    pub(crate) fn flush_ext_images(&mut self, window: &mut Window, cx: &mut gpui_kit::App) {
        for img in self.ext_images_to_drop.drain(..) {
            if let Some(render) = img.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            img.remove_asset(cx);
        }
    }

    pub(crate) fn extension_flush_window_sync(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flush_ext_images(window, cx);
        if self.pending_root_field_reset {
            self.pending_root_field_reset = false;
            if matches!(self.mode, LauncherMode::Root) {
                self.field.update(cx, |field, cx| {
                    field.set_value("", window, cx);
                    field.set_placeholder(crate::ui::launcher::PLACEHOLDER, window, cx);
                    field.focus(window, cx);
                });
            }
        }
        let (field_sync, placeholder_sync, focus_search) = match &mut self.mode {
            LauncherMode::Extension(ext) => {
                let want_focus = std::mem::take(&mut ext.pending_focus_search)
                    && matches!(ext.root_kind(), Some(RootKind::List | RootKind::Grid) | None)
                    && !ext.actions_open
                    && !ext.dropdown_open
                    && ext.form_open_dropdown.is_none()
                    && self.permission_ask.is_none();
                (
                    ext.pending_field_sync.take(),
                    ext.pending_placeholder_sync.take(),
                    want_focus,
                )
            }
            _ => return,
        };
        if let Some(text) = field_sync {
            self.field.update(cx, |field, cx| {
                field.set_value(text, window, cx);
            });
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.adopted_query = None;
            }
        }
        if let Some(ph) = placeholder_sync {
            self.field.update(cx, |field, cx| {
                field.set_placeholder(ph, window, cx);
            });
        }
        if focus_search {
            self.field.update(cx, |field, cx| field.focus(window, cx));
        }
    }

    pub(crate) fn extension_set_notice(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.extension_set_notice_styled(message, false, cx);
    }

    pub(crate) fn extension_set_error_notice(
        &mut self,
        message: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        self.extension_set_notice_styled(message, true, cx);
    }

    fn extension_set_notice_styled(
        &mut self,
        message: impl Into<String>,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let gen = match &mut self.mode {
            LauncherMode::Extension(ext) => {
                ext.status_notice = Some(message.into());
                ext.status_notice_is_error = is_error;
                ext.status_notice_gen += 1;
                ext.status_notice_gen
            }
            _ => return,
        };
        cx.spawn(async move |weak, cx| {
            polled("clear extension status notice", async move {
                cx.background_executor().timer(NOTICE_DURATION).await;
                let _ = weak.update(cx, |view, cx| {
                    if let LauncherMode::Extension(ext) = &mut view.mode {
                        if ext.status_notice_gen == gen {
                            ext.status_notice = None;
                            ext.status_notice_is_error = false;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub fn extension_ui_event(&mut self, ev: UiEvent, cx: &mut Context<Self>) {
        if let UiEvent::LaunchCommand {
            extension,
            name,
            arguments,
            context,
            ..
        } = ev
        {
            self.launch_from_extension(
                extension,
                name,
                flashrail_core::actions::Given { arguments, context },
                cx,
            );
            return;
        }
        let session = event_session(&ev).to_string();
        if self.route_widget_event(&ev, &session, cx) {
            return;
        }
        let matches_active = matches!(
            &self.mode,
            LauncherMode::Extension(ext) if ext.session == session
        );
        if !matches_active {
            match &ev {
                UiEvent::ShowHud { text, .. } => {
                    self.status = text.clone();
                    cx.notify();
                    return;
                }
                UiEvent::OpenPreferences {
                    extension, command, ..
                } => {
                    self.brain
                        .open_settings(Some(preferences_deep_link(extension, command.as_deref())));
                    return;
                }
                UiEvent::CloseMainWindow { .. } => {
                    self.hide_launcher();
                    return;
                }
                UiEvent::Closed { .. } => {
                    self.early_ext_events.retain(|(s, _)| s != &session);
                    return;
                }
                UiEvent::ShowToast { title, message, .. }
                | UiEvent::UpdateToast { title, message, .. } => {
                    self.status = if message.is_empty() {
                        title.clone()
                    } else {
                        format!("{title}: {message}")
                    };
                    cx.notify();
                }
                UiEvent::HideToast { .. } => {
                    self.status.clear();
                    cx.notify();
                }
                _ => {}
            }
            if let Some((_, buf)) = self.early_ext_events.iter_mut().find(|(s, _)| s == &session) {
                if buf.len() < 64 {
                    buf.push(ev);
                }
            } else {
                if self.early_ext_events.len() >= 4 {
                    self.early_ext_events.remove(0);
                }
                self.early_ext_events.push((session, vec![ev]));
            }
            return;
        }

        match ev {
            UiEvent::Render { ops, .. } => {
                let mut auto_announce: Option<(String, String, Value)> = None;
                let light = self.colours.light;
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    let prev_kind = ext.root_kind();
                    if let Err(err) = ext.tree.apply_value(&ops) {
                        ext.status_notice = Some(err);
                    } else {
                        ext.version += 1;
                        let next_kind = ext.root_kind();
                        if next_kind != Some(RootKind::Form) {
                            ext.form_open_dropdown = None;
                            ext.form_dropdown_filter.clear();
                            ext.form_dropdown_selected = 0;
                            ext.hovered_form_dropdown = None;
                            ext.form_dropdown_reveal_pending = false;
                        } else if let Some(open_key) = ext.form_open_dropdown.as_deref() {
                            let still_dropdown = ext.tree.top().is_some_and(|root| {
                                form_fields_of(&ext.tree, root).iter().any(|f| {
                                    f.key == open_key
                                        && matches!(f.kind, FormFieldKind::Dropdown { .. })
                                })
                            });
                            if !still_dropdown {
                                ext.form_open_dropdown = None;
                                ext.form_dropdown_filter.clear();
                                ext.form_dropdown_selected = 0;
                                ext.hovered_form_dropdown = None;
                                ext.form_dropdown_reveal_pending = false;
                            }
                        }
                        if prev_kind != next_kind
                            && matches!(next_kind, Some(RootKind::List | RootKind::Grid))
                        {
                            ext.pending_focus_search = true;
                        }
                        let rows = ext.visible_rows();
                        let count = items_of(&rows).len();
                        if count == 0 {
                            ext.selected = 0;
                        } else if ext.selected >= count {
                            ext.selected = count - 1;
                        }
                        if ext.pagination_asked_at.is_some_and(|at| count != at) {
                            ext.pagination_asked_at = None;
                        }
                        let sp = search_props(ext.tree.top());
                        let next_ph = if sp.placeholder.is_empty() {
                            format!("Search {}...", ext.title)
                        } else {
                            sp.placeholder
                        };
                        if next_ph != ext.last_placeholder {
                            ext.last_placeholder = next_ph.clone();
                            ext.pending_placeholder_sync = Some(next_ph);
                        }
                        if let Some(dd) = ext.current_dropdown(light) {
                            if let Some(controlled) = dd.value {
                                ext.dropdown_value = Some(controlled);
                            } else if !ext.dropdown_announced.contains(&dd.id) {
                                let stored = if dd.store_value {
                                    let key = dd
                                        .name
                                        .as_deref()
                                        .unwrap_or(DEFAULT_DROPDOWN_STORE_KEY);
                                    ext.stored_fields
                                        .get(key)
                                        .and_then(Value::as_str)
                                        .map(str::to_string)
                                } else {
                                    None
                                };
                                let chosen = stored
                                    .or(dd.initial)
                                    .or_else(|| dd.options.first().map(|o| o.value.clone()));
                                if let Some(val) = chosen {
                                    ext.dropdown_value = Some(val.clone());
                                    ext.dropdown_announced.insert(dd.id);
                                    if let Some(h) = dd.on_change {
                                        auto_announce =
                                            Some((ext.session.clone(), h, json!([val])));
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some((sess, handler, args)) = auto_announce {
                    self.extension_fire_handler(sess, handler, Some(args), cx);
                }
                cx.notify();
            }
            UiEvent::ShowToast {
                id,
                title,
                message,
                style,
                actions,
                ..
            }
            | UiEvent::UpdateToast {
                id,
                title,
                message,
                style,
                actions,
                ..
            } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.toast = Some(ActiveToast {
                        id,
                        title,
                        message,
                        style,
                        actions: toast_actions(&actions),
                    });
                }
                cx.notify();
            }
            UiEvent::HideToast { id, .. } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    if ext.toast.as_ref().is_some_and(|t| t.id == id || id.is_empty()) {
                        ext.toast = None;
                    }
                }
                cx.notify();
            }
            UiEvent::ShowHud { text, .. } => {
                let hud_gen = if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.hud = Some(text);
                    ext.hud_gen += 1;
                    ext.hud_gen
                } else {
                    return;
                };
                cx.spawn(async move |weak, cx| {
                    polled("dismiss extension hud", async move {
                        cx.background_executor().timer(HUD_DURATION).await;
                        let _ = weak.update(cx, |view, cx| {
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                if ext.hud_gen == hud_gen {
                                    ext.hud = None;
                                    cx.notify();
                                }
                            }
                        });
                    })
                    .await
                })
                .detach();
                cx.notify();
            }
            UiEvent::SetSearchText { text, .. } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.query = text.clone();
                    ext.adopted_query = Some(text.clone());
                    ext.pending_field_sync = Some(text);
                    ext.selected = 0;
                    ext.scroll_top = 0.0;
                }
                cx.notify();
            }
            UiEvent::Navigation { depth, pop, .. } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    let changed = ext.nav_depth != depth;
                    ext.nav_depth = depth.max(1);
                    ext.nav_pop = (!pop.is_empty()).then_some(pop);
                    if changed {
                        ext.selected = 0;
                        ext.scroll_top = 0.0;
                        ext.actions_open = false;
                        ext.action_filter.clear();
                        ext.action_submenu_stack.clear();
                        ext.dropdown_open = false;
                        ext.dropdown_filter.clear();
                        ext.dropdown_value = None;
                        ext.dropdown_announced.clear();
                        ext.hovered_item = None;
                        ext.status_notice = None;
                        ext.toast = None;
                        ext.detail_scroll.set_offset(point(px(0.0), px(0.0)));
                        ext.meta_scroll.set_offset(point(px(0.0), px(0.0)));
                        ext.form_scroll.set_offset(point(px(0.0), px(0.0)));
                        ext.form_autofocused = false;
                        ext.form_focus_index = 0;
                        ext.form_open_dropdown = None;
                        ext.form_dropdown_selected = 0;
                        ext.form_dropdown_filter.clear();
                        ext.hovered_form_dropdown = None;
                        ext.form_dropdown_reveal_pending = false;
                        ext.status_notice_is_error = false;
                        ext.loading_started = None;
                        ext.form_values.clear();
                        ext.form_synced_controlled.clear();
                        ext.form_tag_cursor.clear();
                        ext.form_inputs.clear();
                        ext.form_areas.clear();
                        ext.form_subs.clear();
                        ext.form_password_shown.clear();
                        ext.pagination_asked_at = None;
                        ext.pending_focus_search = true;
                        if !ext.query.is_empty() {
                            ext.query.clear();
                            ext.adopted_query = Some(String::new());
                            ext.pending_field_sync = Some(String::new());
                        }
                    }
                }
                cx.notify();
            }
            UiEvent::PopToRoot { .. } => {
                let unload_session = match &mut self.mode {
                    LauncherMode::Extension(ext) => {
                        ext.drain_images_into(&mut self.ext_images_to_drop);
                        Some(ext.session.clone())
                    }
                    _ => None,
                };
                self.mode = LauncherMode::Root;
                self.pending_root_field_reset = true;
                self.selected = 0;
                self.selection_moved = false;
                self.scroll_top = 0.0;
                if let Some(sess) = unload_session {
                    let ans = self.brain.unload_extension(sess);
                    cx.spawn(async move |_, _| {
                        polled("unload extension on popToRoot", async move {
                            let _ = ans.await;
                        })
                        .await
                    })
                    .detach();
                }
                self.search(cx);
                self.settle(cx);
                cx.notify();
            }
            UiEvent::CloseMainWindow { .. } => {
                self.hide_launcher();
            }
            UiEvent::OpenPreferences {
                extension, command, ..
            } => {
                self.brain
                    .open_settings(Some(preferences_deep_link(&extension, command.as_deref())));
            }
            UiEvent::Crashed { reason, .. } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.crashed = Some(if reason.is_empty() {
                        "The extension stopped unexpectedly.".to_string()
                    } else {
                        reason
                    });
                    ext.actions_open = false;
                    ext.dropdown_open = false;
                    ext.form_open_dropdown = None;
                    ext.form_dropdown_filter.clear();
                    ext.hovered_form_dropdown = None;
                    ext.form_dropdown_reveal_pending = false;
                    ext.loading_started = None;
                }
                cx.notify();
            }
            UiEvent::Closed { .. } => {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.drain_images_into(&mut self.ext_images_to_drop);
                }
                self.mode = LauncherMode::Root;
                self.pending_root_field_reset = true;
                self.selected = 0;
                self.selection_moved = false;
                self.scroll_top = 0.0;
                self.search(cx);
                self.settle(cx);
                cx.notify();
            }
            UiEvent::LaunchCommand { .. } => {}
        }
    }

    pub(crate) fn extension_query_changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.query(cx);
        let dispatch = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return;
            };
            if ext.adopted_query.as_deref() == Some(typed.as_str()) {
                ext.adopted_query = None;
                return;
            }
            ext.adopted_query = None;
            ext.query = typed.clone();
            ext.selected = 0;
            ext.scroll_top = 0.0;
            ext.pagination_asked_at = None;
            ext.detail_scroll.set_offset(point(px(0.0), px(0.0)));
            ext.meta_scroll.set_offset(point(px(0.0), px(0.0)));
            let sp = search_props(ext.tree.top());
            sp.on_change
                .map(|handler| (ext.session.clone(), handler, typed, sp.throttle))
        };

        if let Some((session, handler, text, throttle)) = dispatch {
            if !throttle {
                self.extension_fire_handler(session, handler, Some(json!([text])), cx);
            } else {
                let now = Instant::now();
                let should_send_now = match &mut self.mode {
                    LauncherMode::Extension(ext) => {
                        let ready = ext.search_last_sent.is_none_or(|last| {
                            now.duration_since(last) >= Duration::from_millis(THROTTLE_MS)
                        });
                        if ready {
                            ext.search_last_sent = Some(now);
                            ext.search_trailing = None;
                            ext.search_pending_gen += 1;
                            true
                        } else {
                            ext.search_trailing = Some((handler.clone(), text.clone()));
                            ext.search_pending_gen += 1;
                            let gen = ext.search_pending_gen;
                            let delay = Duration::from_millis(THROTTLE_MS).saturating_sub(
                                now.duration_since(ext.search_last_sent.unwrap_or(now)),
                            );
                            let sess = session.clone();
                            cx.spawn(async move |weak, cx| {
                                polled("extension search throttle", async move {
                                    cx.background_executor().timer(delay).await;
                                    let _ = weak.update(cx, |view, cx| {
                                        let trailing = match &mut view.mode {
                                            LauncherMode::Extension(ext)
                                                if ext.session == sess
                                                    && ext.search_pending_gen == gen =>
                                            {
                                                ext.search_last_sent = Some(Instant::now());
                                                ext.search_trailing.take()
                                            }
                                            _ => None,
                                        };
                                        if let Some((h, t)) = trailing {
                                            view.extension_fire_handler(
                                                sess,
                                                h,
                                                Some(json!([t])),
                                                cx,
                                            );
                                        }
                                    });
                                })
                                .await
                            })
                            .detach();
                            false
                        }
                    }
                    _ => false,
                };
                if should_send_now {
                    self.extension_fire_handler(session, handler, Some(json!([text])), cx);
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn extension_select_index(
        &mut self,
        index: usize,
        scroll_into_view: bool,
        cx: &mut Context<Self>,
    ) {
        let (changed_item, should_paginate) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return;
            };
            let rows = ext.visible_rows();
            let items = items_of(&rows);
            if items.is_empty() {
                ext.selected = 0;
                return;
            }
            let clamped = index.min(items.len() - 1);
            let prev = ext.selected;
            ext.selected = clamped;
            if clamped != prev {
                ext.detail_scroll.set_offset(point(px(0.0), px(0.0)));
                ext.meta_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            if scroll_into_view {
                if let Some(top) = ext.tree.top() {
                    ext.scroll_top = match root_kind(top) {
                        RootKind::Grid => ensure_grid_item_visible(
                            &rows,
                            grid_columns(top),
                            ext.across,
                            grid_aspect_ratio(top),
                            clamped,
                            ext.scroll_top,
                            ext.viewport,
                        ),
                        _ => ensure_list_item_visible(&rows, clamped, ext.scroll_top, ext.viewport),
                    };
                }
            }
            let on_sel = if clamped != prev {
                ext.tree.top().and_then(|top| {
                    let handler = flashrail_core::exthost::view::handler_ref(
                        top.props.get("onSelectionChange"),
                    )?;
                    let item_id = items.get(clamped).copied()?;
                    let id_prop = ext.tree.element(item_id).map(|n| prop_str(n, "id"))?;
                    Some((ext.session.clone(), handler, id_prop))
                })
            } else {
                None
            };
            (on_sel, clamped + 4 >= items.len())
        };
        if let Some((session, handler, id_val)) = changed_item {
            let arg = if id_val.is_empty() {
                Value::Null
            } else {
                Value::String(id_val)
            };
            self.extension_fire_handler(session, handler, Some(json!([arg])), cx);
        }
        if should_paginate {
            self.extension_maybe_load_more(cx);
        }
        cx.notify();
    }

    pub(crate) fn extension_maybe_load_more(&mut self, cx: &mut Context<Self>) {
        let req = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return;
            };
            let Some(top) = ext.tree.top() else {
                return;
            };
            let Some(pg) = pagination_of(top) else {
                return;
            };
            if !pg.has_more {
                return;
            }
            let Some(handler) = pg.on_load_more else {
                return;
            };
            let count = items_of(&ext.visible_rows()).len();
            if ext.pagination_asked_at == Some(count) {
                return;
            }
            ext.pagination_asked_at = Some(count);
            (ext.session.clone(), handler)
        };
        self.extension_fire_handler(req.0, req.1, None, cx);
    }

    pub(crate) fn extension_run_primary_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let primary = match &self.mode {
            LauncherMode::Extension(ext) => {
                let actions = ext.active_actions();
                if matches!(ext.root_kind(), Some(RootKind::Form)) {
                    actions
                        .iter()
                        .find(|a| a.tag == "Action.SubmitForm")
                        .or_else(|| actions.iter().find(|a| a.is_runnable()))
                        .cloned()
                } else {
                    actions.into_iter().find(|a| a.is_runnable())
                }
            }
            _ => None,
        };
        if let Some(action) = primary {
            self.extension_execute_action(action, window, cx);
        }
    }

    pub(crate) fn extension_execute_action(
        &mut self,
        action: ActionEntry,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.id == CONFIGURE_ACTION_ID || action.tag == "FlashRail.ConfigureExtension" {
            let slug = match &self.mode {
                LauncherMode::Extension(ext) => ext.extension.clone(),
                _ => return,
            };
            if !slug.is_empty() {
                self.brain
                    .open_settings(Some(format!("extensions:{slug}")));
            }
            return;
        }
        if !action.submenu.is_empty() {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.actions_open = true;
                ext.action_submenu_stack.push(action.title);
                ext.action_filter.clear();
                ext.action_selected = 0;
                ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            return;
        }
        if action.tag == "Action.SubmitForm" {
            self.form_persist_stored_fields();
            let (session, values) = match &self.mode {
                LauncherMode::Extension(ext) => {
                    (ext.session.clone(), Value::Object(ext.form_values.clone()))
                }
                _ => return,
            };
            if let Some(handler) = action.handler {
                self.extension_fire_handler(session, handler, Some(json!([values])), cx);
            }
            return;
        }
        if flashrail_core::exthost::view::BUILTIN_ACTIONS.contains(&action.tag.as_str()) {
            let callback_arg = builtin_callback_arg(&action.tag, &action.props);
            let props = Value::Object(action.props.clone());
            self.extension_run_builtin_with_callback(
                action.tag.clone(),
                props,
                action.handler.map(|h| (h, callback_arg)),
                cx,
            );
            return;
        }
        if let Some(handler) = action.handler {
            if let LauncherMode::Extension(ext) = &self.mode {
                let sess = ext.session.clone();
                self.extension_fire_handler(sess, handler, None, cx);
            }
        }
    }

    pub(crate) fn extension_fire_handler(
        &mut self,
        session: String,
        handler: String,
        args: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        let ans = self.brain.activate_handler(session.clone(), handler, args);
        cx.spawn(async move |weak, cx| {
            polled("extension activate_handler", async move {
                let res = ans.await;
                if let Err(err) = res {
                    let _ = weak.update(cx, |view, cx| {
                        let same = matches!(
                            &view.mode,
                            LauncherMode::Extension(ext) if ext.session == session
                        );
                        if same {
                            view.extension_set_notice(err, cx);
                        }
                    });
                }
            })
            .await
        })
        .detach();
    }

    pub(crate) fn extension_run_builtin(
        &mut self,
        tag: String,
        props: Value,
        cx: &mut Context<Self>,
    ) {
        self.extension_run_builtin_with_callback(tag, props, None, cx);
    }

    fn extension_run_builtin_with_callback(
        &mut self,
        tag: String,
        props: Value,
        on_ok: Option<(String, Option<Value>)>,
        cx: &mut Context<Self>,
    ) {
        let session = match &self.mode {
            LauncherMode::Extension(ext) => ext.session.clone(),
            _ => return,
        };
        let ans = self.brain.perform_builtin(session.clone(), tag, props);
        cx.spawn(async move |weak, cx| {
            polled("extension perform_builtin", async move {
                let res = ans.await;
                let _ = weak.update(cx, |view, cx| {
                    let same = matches!(
                        &view.mode,
                        LauncherMode::Extension(ext) if ext.session == session
                    );
                    if !same {
                        return;
                    }
                    match res {
                        Ok(msg) => {
                            if !msg.is_empty() {
                                view.extension_set_notice(msg, cx);
                            }
                            if let Some((handler, arg)) = on_ok {
                                view.extension_fire_handler(session, handler, arg, cx);
                            }
                        }
                        Err(err) => view.extension_set_notice(err, cx),
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn extension_relaunch_crashed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cmd_id = match &self.mode {
            LauncherMode::Extension(ext)
                if !ext.extension.is_empty() && !ext.command.is_empty() =>
            {
                format!("{}:{}", ext.extension, ext.command)
            }
            _ => return,
        };
        self.exit_subview_to_root(window, cx);
        self.launch_by_id(cmd_id, cx);
    }

    pub fn open_markdown_link(&mut self, url: String, cx: &mut Context<Self>) {
        let session = match &self.mode {
            LauncherMode::Extension(ext) => Some(ext.session.clone()),
            _ => None,
        };
        let ans = self.brain.open_url(url);
        cx.spawn(async move |weak, cx| {
            polled("open extension markdown link", async move {
                if let Err(why) = ans.await {
                    let _ = weak.update(cx, |view, cx| {
                        let same = match (&view.mode, &session) {
                            (LauncherMode::Extension(ext), Some(s)) => &ext.session == s,
                            _ => false,
                        };
                        if same {
                            view.extension_set_error_notice(why, cx);
                        }
                    });
                }
            })
            .await
        })
        .detach();
    }

    pub(crate) fn resolve_ext_icon_asset_state(
        &mut self,
        icon: &ExtIcon,
        cx: &mut Context<Self>,
    ) -> ResolvedIconAsset {
        if !self.up {
            return ResolvedIconAsset::None;
        }
        match &icon.kind {
            ExtIconKind::Image(src) => {
                let lower = src.to_ascii_lowercase();
                if lower.starts_with("data:") {
                    let LauncherMode::Extension(ext) = &mut self.mode else {
                        return ResolvedIconAsset::None;
                    };
                    if let Some(cached) = ext.data_uris.get(src) {
                        return match cached {
                            Some(img) => ResolvedIconAsset::Loaded(img.clone()),
                            None => ResolvedIconAsset::None,
                        };
                    }
                    let decoded = decode_data_uri_image(src);
                    while ext.data_uris.len() >= IMAGE_CACHE_CAP {
                        let Some(oldest) = ext.data_uri_order.pop_front() else {
                            break;
                        };
                        if let Some(Some(img)) = ext.data_uris.remove(&oldest) {
                            self.ext_images_to_drop.push(img);
                        }
                    }
                    ext.data_uri_order.push_back(src.clone());
                    ext.data_uris.insert(src.clone(), decoded.clone());
                    return match decoded {
                        Some(img) => ResolvedIconAsset::Loaded(img),
                        None => ResolvedIconAsset::None,
                    };
                }
                if !lower.starts_with("http://") && !lower.starts_with("https://") {
                    return ResolvedIconAsset::None;
                }
                let now = cx.background_executor().now();
                let session = {
                    let LauncherMode::Extension(ext) = &mut self.mode else {
                        return ResolvedIconAsset::None;
                    };
                    match ext.remote_images.get(src) {
                        Some(AssetSlot::Loaded(img)) => {
                            return ResolvedIconAsset::Loaded(img.clone());
                        }
                        Some(AssetSlot::Pending) => return ResolvedIconAsset::Pending,
                        Some(AssetSlot::Missing) => return ResolvedIconAsset::None,
                        Some(AssetSlot::TransientFail(when))
                            if now.saturating_duration_since(*when) < REMOTE_RETRY_COOLDOWN =>
                        {
                            return ResolvedIconAsset::None;
                        }
                        Some(AssetSlot::TransientFail(_)) | None => {
                            let is_new = !ext.remote_images.contains_key(src);
                            if is_new && ext.remote_images.len() >= IMAGE_CACHE_CAP {
                                let mut tries = ext.remote_image_order.len();
                                while ext.remote_images.len() >= IMAGE_CACHE_CAP && tries > 0 {
                                    tries -= 1;
                                    let Some(oldest) = ext.remote_image_order.pop_front() else {
                                        break;
                                    };
                                    if matches!(
                                        ext.remote_images.get(&oldest),
                                        Some(AssetSlot::Pending)
                                    ) {
                                        ext.remote_image_order.push_back(oldest);
                                        continue;
                                    }
                                    if let Some(AssetSlot::Loaded(img)) =
                                        ext.remote_images.remove(&oldest)
                                    {
                                        self.ext_images_to_drop.push(img);
                                    }
                                }
                                if ext.remote_images.len() >= IMAGE_CACHE_CAP {
                                    return ResolvedIconAsset::Pending;
                                }
                            }
                            if is_new {
                                ext.remote_image_order.push_back(src.clone());
                            }
                            ext.remote_images.insert(src.clone(), AssetSlot::Pending);
                            ext.session.clone()
                        }
                    }
                };
                let url = src.clone();
                let ans = self.brain.extension_remote_image(url.clone());
                cx.spawn(async move |weak, cx| {
                    polled("load extension remote image", async move {
                        let res = ans.await;
                        let _ = weak.update(cx, |view, cx| {
                            let LauncherMode::Extension(ext) = &mut view.mode else {
                                return;
                            };
                            if ext.session != session {
                                return;
                            }
                            if !matches!(ext.remote_images.get(&url), Some(AssetSlot::Pending)) {
                                return;
                            }
                            let slot = match res {
                                Ok(Some((bytes, ext_name))) => {
                                    match decode_asset_image(bytes, &ext_name) {
                                        Some(img) => AssetSlot::Loaded(img),
                                        None => AssetSlot::Missing,
                                    }
                                }
                                Ok(None) => AssetSlot::Missing,
                                Err(_) => AssetSlot::TransientFail(cx.background_executor().now()),
                            };
                            if let Some(AssetSlot::Loaded(prev)) =
                                ext.remote_images.insert(url, slot)
                            {
                                view.ext_images_to_drop.push(prev);
                            }
                            cx.notify();
                        });
                    })
                    .await
                })
                .detach();
                ResolvedIconAsset::Pending
            }
            ExtIconKind::Asset(name) => {
                let session = {
                    let LauncherMode::Extension(ext) = &mut self.mode else {
                        return ResolvedIconAsset::None;
                    };
                    match ext.assets.get(name) {
                        Some(AssetSlot::Loaded(img)) => {
                            return ResolvedIconAsset::Loaded(img.clone());
                        }
                        Some(AssetSlot::Pending) => return ResolvedIconAsset::Pending,
                        Some(AssetSlot::Missing) | Some(AssetSlot::TransientFail(_)) => {
                            return ResolvedIconAsset::None;
                        }
                        None => {
                            if ext.assets.len() >= IMAGE_CACHE_CAP {
                                let mut tries = ext.asset_order.len();
                                while ext.assets.len() >= IMAGE_CACHE_CAP && tries > 0 {
                                    tries -= 1;
                                    let Some(oldest) = ext.asset_order.pop_front() else {
                                        break;
                                    };
                                    if matches!(ext.assets.get(&oldest), Some(AssetSlot::Pending)) {
                                        ext.asset_order.push_back(oldest);
                                        continue;
                                    }
                                    if let Some(AssetSlot::Loaded(img)) = ext.assets.remove(&oldest)
                                    {
                                        self.ext_images_to_drop.push(img);
                                    }
                                }
                                if ext.assets.len() >= IMAGE_CACHE_CAP {
                                    return ResolvedIconAsset::Pending;
                                }
                            }
                            ext.asset_order.push_back(name.clone());
                            ext.assets.insert(name.clone(), AssetSlot::Pending);
                            ext.session.clone()
                        }
                    }
                };
                let asset_name = name.clone();
                let ans = self
                    .brain
                    .extension_asset_raw(session.clone(), asset_name.clone());
                cx.spawn(async move |weak, cx| {
                    polled("load extension asset", async move {
                        let res = ans.await;
                        let _ = weak.update(cx, |view, cx| {
                            let LauncherMode::Extension(ext) = &mut view.mode else {
                                return;
                            };
                            if ext.session != session {
                                return;
                            }
                            if !matches!(ext.assets.get(&asset_name), Some(AssetSlot::Pending)) {
                                return;
                            }
                            let slot = match res {
                                Ok(Some((bytes, ext_name))) => {
                                    match decode_asset_image(bytes, &ext_name) {
                                        Some(img) => AssetSlot::Loaded(img),
                                        None => AssetSlot::Missing,
                                    }
                                }
                                _ => AssetSlot::Missing,
                            };
                            if let Some(AssetSlot::Loaded(prev)) =
                                ext.assets.insert(asset_name, slot)
                            {
                                view.ext_images_to_drop.push(prev);
                            }
                            cx.notify();
                        });
                    })
                    .await
                })
                .detach();
                ResolvedIconAsset::Pending
            }
            ExtIconKind::Glyph(_) | ExtIconKind::Mark(_) => ResolvedIconAsset::None,
        }
    }

    pub(crate) fn extension_step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pop_info = match &self.mode {
            LauncherMode::Extension(ext) if ext.nav_depth > 1 => {
                ext.nav_pop.clone().map(|h| (ext.session.clone(), h))
            }
            _ => None,
        };
        if let Some((session, handler)) = pop_info {
            self.extension_fire_handler(session, handler, None, cx);
            return;
        }
        self.exit_subview_to_root(window, cx);
    }

    fn is_actions_chord(&self, input: &KeyInput) -> bool {
        self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || ((input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key.eq_ignore_ascii_case("k"))
    }

    pub(crate) fn extension_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (
            is_crashed,
            actions_open,
            dropdown_open,
            form_dropdown_open,
            root_kind_opt,
            extension_slug,
        ) = match &self.mode {
            LauncherMode::Extension(ext) => (
                ext.crashed.is_some(),
                ext.actions_open,
                ext.dropdown_open,
                ext.form_open_dropdown.is_some(),
                ext.root_kind(),
                ext.extension.clone(),
            ),
            _ => return false,
        };

        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;

        if is_crashed {
            if input.key == "Escape" || (plain && input.key == "Enter") {
                self.exit_subview_to_root(window, cx);
                return true;
            }
            if (input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key.eq_ignore_ascii_case("r")
            {
                self.extension_relaunch_crashed(window, cx);
                return true;
            }
            if (input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key == ","
                && !extension_slug.is_empty()
            {
                self.brain
                    .open_settings(Some(format!("extensions:{extension_slug}")));
                return true;
            }
            return true;
        }

        if actions_open {
            return self.extension_action_panel_key(input, window, cx);
        }
        if dropdown_open {
            return self.extension_dropdown_key(input, window, cx);
        }
        if form_dropdown_open {
            return self.extension_form_dropdown_key(input, window, cx);
        }

        if self.is_actions_chord(input) {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.actions_open = true;
                ext.action_filter.clear();
                ext.action_selected = 0;
                ext.action_submenu_stack.clear();
                ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                ext.form_open_dropdown = None;
                ext.form_dropdown_filter.clear();
                ext.hovered_form_dropdown = None;
            }
            cx.notify();
            return true;
        }

        if (input.ctrl || input.meta)
            && !input.alt
            && !input.shift
            && input.key == ","
            && !extension_slug.is_empty()
        {
            self.brain
                .open_settings(Some(format!("extensions:{extension_slug}")));
            return true;
        }

        if (input.ctrl || input.meta)
            && !input.alt
            && !input.shift
            && input.key.eq_ignore_ascii_case("p")
        {
            let seed_idx = match &self.mode {
                LauncherMode::Extension(ext) => {
                    ext.current_dropdown(self.colours.light).map(|dd| {
                        let active = dd.value.as_deref().or(ext.dropdown_value.as_deref());
                        active
                            .and_then(|v| dd.options.iter().position(|o| o.value == v))
                            .unwrap_or(0)
                    })
                }
                _ => None,
            };
            if let Some(idx) = seed_idx {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.dropdown_open = true;
                    ext.dropdown_filter.clear();
                    ext.dropdown_selected = idx;
                    scroll_handle_to_index(&ext.dropdown_scroll, idx, 31.0, 220.0);
                }
                cx.notify();
                return true;
            }
        }

        match root_kind_opt {
            Some(RootKind::Form) => {
                if (input.ctrl || input.meta) && !input.alt && input.key == "Enter" {
                    self.extension_run_primary_action(window, cx);
                    return true;
                }
                if input.key == "Escape" {
                    self.extension_step_back(window, cx);
                    return true;
                }
                if input.key == "Tab" && !input.ctrl && !input.alt && !input.meta {
                    self.form_step_focus(if input.shift { -1 } else { 1 }, window, cx);
                    return true;
                }
                if plain
                    && matches!(
                        input.key.as_str(),
                        "Space"
                            | " "
                            | "Enter"
                            | "Down"
                            | "ArrowDown"
                            | "Up"
                            | "ArrowUp"
                            | "Left"
                            | "ArrowLeft"
                            | "Right"
                            | "ArrowRight"
                    )
                    && self.form_activate_focused_control(&input.key, window, cx)
                {
                    return true;
                }
                if input.ctrl || input.alt || input.meta {
                    let matched = match &self.mode {
                        LauncherMode::Extension(ext) => {
                            find_action_for(input, &ext.active_actions()).cloned()
                        }
                        _ => None,
                    };
                    if let Some(action) = matched {
                        self.extension_execute_action(action, window, cx);
                        return true;
                    }
                }
                false
            }
            Some(RootKind::Detail) | Some(RootKind::Unknown(_)) => {
                if input.key == "Escape" {
                    self.extension_step_back(window, cx);
                    return true;
                }
                if plain && input.key == "Enter" {
                    self.extension_run_primary_action(window, cx);
                    return true;
                }
                if plain {
                    let scrolled = match &mut self.mode {
                        LauncherMode::Extension(ext) => {
                            let cur = -f32::from(ext.detail_scroll.offset().y);
                            let max_y = f32::from(ext.detail_scroll.max_offset().y).max(0.0);
                            let page = (ext.viewport * 0.80).max(160.0);
                            let next = match input.key.as_str() {
                                "Down" | "ArrowDown" => Some((cur + 48.0).clamp(0.0, max_y)),
                                "Up" | "ArrowUp" => Some((cur - 48.0).clamp(0.0, max_y)),
                                "PageDown" | "Space" | " " => Some((cur + page).clamp(0.0, max_y)),
                                "PageUp" => Some((cur - page).clamp(0.0, max_y)),
                                "Home" => Some(0.0),
                                "End" => Some(max_y),
                                _ => None,
                            };
                            if let Some(y) = next {
                                ext.detail_scroll.set_offset(point(px(0.0), px(-y)));
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    };
                    if scrolled {
                        cx.notify();
                        return true;
                    }
                }
                let matched = match &self.mode {
                    LauncherMode::Extension(ext) => {
                        find_action_for(input, &ext.active_actions()).cloned()
                    }
                    _ => None,
                };
                if let Some(action) = matched {
                    self.extension_execute_action(action, window, cx);
                    return true;
                }
                true
            }
            Some(RootKind::List) | Some(RootKind::Grid) | None => {
                if input.key == "Escape" {
                    let has_query = !self.query(cx).is_empty()
                        || matches!(&self.mode, LauncherMode::Extension(ext) if !ext.query.is_empty());
                    if has_query {
                        if let LauncherMode::Extension(ext) = &mut self.mode {
                            ext.adopted_query = None;
                        }
                        self.field
                            .update(cx, |f, cx| f.set_value("", window, cx));
                        self.extension_query_changed(cx);
                        return true;
                    }
                    self.extension_step_back(window, cx);
                    return true;
                }
                if plain && input.key == "Enter" {
                    self.extension_run_primary_action(window, cx);
                    return true;
                }
                // Explicit extension action shortcuts take precedence over Emacs Ctrl+N/Ctrl+P.
                if input.ctrl || input.alt || input.meta {
                    let matched = match &self.mode {
                        LauncherMode::Extension(ext) => {
                            find_action_for(input, &ext.active_actions()).cloned()
                        }
                        _ => None,
                    };
                    if let Some(action) = matched {
                        self.extension_execute_action(action, window, cx);
                        return true;
                    }
                }
                let is_grid = matches!(root_kind_opt, Some(RootKind::Grid));
                let query = self.query(cx);
                let query_empty = query.is_empty();
                let sel_range = self.selection(cx);
                let caret_at_end =
                    sel_range.start == sel_range.end && sel_range.end == query.len();
                let (rows, selected, cols) = match &self.mode {
                    LauncherMode::Extension(ext) => {
                        let cols = ext.tree.top().map(grid_columns).unwrap_or(5);
                        (ext.visible_rows(), ext.selected, cols)
                    }
                    _ => (Vec::new(), 0, 5),
                };
                let count = items_of(&rows).len();
                if count > 0 {
                    if (plain && matches!(input.key.as_str(), "Down" | "ArrowDown"))
                        || (input.ctrl
                            && !input.alt
                            && !input.shift
                            && input.key.eq_ignore_ascii_case("n"))
                    {
                        let next = if is_grid {
                            grid_step_vertical(&rows, cols, selected, true)
                        } else {
                            (selected + 1).min(count - 1)
                        };
                        self.extension_select_index(next, true, cx);
                        return true;
                    }
                    if (plain && matches!(input.key.as_str(), "Up" | "ArrowUp"))
                        || (input.ctrl
                            && !input.alt
                            && !input.shift
                            && input.key.eq_ignore_ascii_case("p"))
                    {
                        let next = if is_grid {
                            grid_step_vertical(&rows, cols, selected, false)
                        } else {
                            selected.saturating_sub(1)
                        };
                        self.extension_select_index(next, true, cx);
                        return true;
                    }
                    if is_grid
                        && !input.alt
                        && !input.shift
                        && matches!(input.key.as_str(), "Right" | "ArrowRight")
                        && (query_empty || caret_at_end || input.ctrl)
                    {
                        self.extension_select_index((selected + 1).min(count - 1), true, cx);
                        return true;
                    }
                    if is_grid
                        && !input.alt
                        && !input.shift
                        && matches!(input.key.as_str(), "Left" | "ArrowLeft")
                        && (query_empty || (caret_at_end && selected > 0) || input.ctrl)
                    {
                        self.extension_select_index(selected.saturating_sub(1), true, cx);
                        return true;
                    }
                    if is_grid && !input.ctrl && !input.alt && !input.meta && input.key == "Tab" {
                        let next = if input.shift {
                            selected.saturating_sub(1)
                        } else {
                            (selected + 1).min(count - 1)
                        };
                        self.extension_select_index(next, true, cx);
                        return true;
                    }
                    if plain && input.key == "PageDown" {
                        let step = if is_grid { cols * 2 } else { 8 };
                        self.extension_select_index((selected + step).min(count - 1), true, cx);
                        return true;
                    }
                    if plain && input.key == "PageUp" {
                        let step = if is_grid { cols * 2 } else { 8 };
                        self.extension_select_index(selected.saturating_sub(step), true, cx);
                        return true;
                    }
                    if plain && input.key == "Home" && query_empty {
                        self.extension_select_index(0, true, cx);
                        return true;
                    }
                    if plain && input.key == "End" && query_empty {
                        self.extension_select_index(count - 1, true, cx);
                        return true;
                    }
                }

                // Allow Alt+Down / Alt+Up to scroll split List.Item.Detail.
                if input.alt && !input.ctrl && !input.meta {
                    let delta = match input.key.as_str() {
                        "Down" | "ArrowDown" => Some(48.0),
                        "Up" | "ArrowUp" => Some(-48.0),
                        _ => None,
                    };
                    if let Some(d) = delta {
                        if let LauncherMode::Extension(ext) = &mut self.mode {
                            let cur = -f32::from(ext.detail_scroll.offset().y);
                            let max_y = f32::from(ext.detail_scroll.max_offset().y).max(0.0);
                            ext.detail_scroll
                                .set_offset(point(px(0.0), px(-(cur + d).clamp(0.0, max_y))));
                        }
                        cx.notify();
                        return true;
                    }
                }

                let matched = match &self.mode {
                    LauncherMode::Extension(ext) => {
                        find_action_for(input, &ext.active_actions()).cloned()
                    }
                    _ => None,
                };
                if let Some(action) = matched {
                    self.extension_execute_action(action, window, cx);
                    return true;
                }
                false
            }
        }
    }

    fn extension_action_panel_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let entries = match &self.mode {
            LauncherMode::Extension(ext) => ext.panel_entries(),
            _ => return true,
        };
        let len = entries.len();
        if input.key == "Escape" || self.is_actions_chord(input) {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if input.key == "Escape" && !ext.action_filter.is_empty() {
                    ext.action_filter.clear();
                    ext.action_selected = 0;
                    ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                } else if input.key == "Escape" && !ext.action_submenu_stack.is_empty() {
                    ext.action_submenu_stack.pop();
                    ext.action_filter.clear();
                    ext.action_selected = 0;
                    ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                } else {
                    ext.actions_open = false;
                    ext.action_filter.clear();
                    ext.action_submenu_stack.clear();
                }
            }
            cx.notify();
            return true;
        }
        if (input.ctrl || input.meta) && !input.alt && !input.shift && input.key == "," {
            let slug = match &mut self.mode {
                LauncherMode::Extension(ext) => {
                    ext.actions_open = false;
                    ext.action_filter.clear();
                    ext.action_submenu_stack.clear();
                    ext.extension.clone()
                }
                _ => String::new(),
            };
            if !slug.is_empty() {
                self.brain
                    .open_settings(Some(format!("extensions:{slug}")));
            }
            cx.notify();
            return true;
        }
        if input.ctrl || input.alt || input.meta {
            if let Some(action) = find_action_for(input, &entries).cloned() {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.actions_open = false;
                    ext.action_filter.clear();
                    ext.action_submenu_stack.clear();
                }
                self.extension_execute_action(action, window, cx);
                cx.notify();
                return true;
            }
        }
        if matches!(input.key.as_str(), "Down" | "ArrowDown")
            || (input.ctrl && !input.shift && input.key.eq_ignore_ascii_case("n"))
        {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    ext.action_selected = (ext.action_selected + 1) % len;
                    scroll_handle_to_index(&ext.action_scroll, ext.action_selected, 33.0, 240.0);
                }
            }
            cx.notify();
            return true;
        }
        if matches!(input.key.as_str(), "Up" | "ArrowUp")
            || (input.ctrl && !input.shift && input.key.eq_ignore_ascii_case("p"))
        {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    ext.action_selected = if ext.action_selected == 0 {
                        len - 1
                    } else {
                        ext.action_selected - 1
                    };
                    scroll_handle_to_index(&ext.action_scroll, ext.action_selected, 33.0, 240.0);
                }
            }
            cx.notify();
            return true;
        }
        if matches!(input.key.as_str(), "Left" | "ArrowLeft") {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if ext.action_filter.is_empty() && !ext.action_submenu_stack.is_empty() {
                    ext.action_submenu_stack.pop();
                    ext.action_selected = 0;
                    ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }
            }
            return true;
        }
        if matches!(input.key.as_str(), "Right" | "ArrowRight" | "Enter") {
            let chosen = match &self.mode {
                LauncherMode::Extension(ext) => entries.get(ext.action_selected).cloned(),
                _ => None,
            };
            if let Some(action) = chosen {
                if matches!(input.key.as_str(), "Right" | "ArrowRight") && action.submenu.is_empty()
                {
                    return true;
                }
                if action.submenu.is_empty() {
                    if let LauncherMode::Extension(ext) = &mut self.mode {
                        ext.actions_open = false;
                        ext.action_filter.clear();
                        ext.action_submenu_stack.clear();
                    }
                }
                self.extension_execute_action(action, window, cx);
                cx.notify();
            }
            return true;
        }
        if input.key == "Backspace" {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if ext.action_filter.is_empty() {
                    if !ext.action_submenu_stack.is_empty() {
                        ext.action_submenu_stack.pop();
                        ext.action_selected = 0;
                        ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                } else {
                    ext.action_filter.pop();
                    ext.action_selected = 0;
                    ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                }
            }
            cx.notify();
            return true;
        }
        if !input.ctrl && !input.alt && !input.meta {
            if let Some(ch) = input.produced.as_deref().filter(|s| !s.is_empty()) {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.action_filter.push_str(ch);
                    ext.action_selected = 0;
                    ext.action_scroll.set_offset(point(px(0.0), px(0.0)));
                }
                cx.notify();
            }
        }
        true
    }

    fn extension_dropdown_key(
        &mut self,
        input: &KeyInput,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let filtered = self.filtered_dropdown_options();
        let len = filtered.len();
        if input.key == "Escape"
            || ((input.ctrl || input.meta)
                && !input.alt
                && !input.shift
                && input.key.eq_ignore_ascii_case("p"))
        {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if input.key == "Escape" && !ext.dropdown_filter.is_empty() {
                    ext.dropdown_filter.clear();
                    ext.dropdown_selected = 0;
                    ext.dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
                } else {
                    ext.dropdown_open = false;
                    ext.dropdown_filter.clear();
                }
            }
            cx.notify();
            return true;
        }
        if matches!(input.key.as_str(), "Down" | "ArrowDown") {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    ext.dropdown_selected = (ext.dropdown_selected + 1) % len;
                    scroll_handle_to_index(&ext.dropdown_scroll, ext.dropdown_selected, 31.0, 220.0);
                }
            }
            cx.notify();
            return true;
        }
        if matches!(input.key.as_str(), "Up" | "ArrowUp") {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                if len > 0 {
                    ext.dropdown_selected = if ext.dropdown_selected == 0 {
                        len - 1
                    } else {
                        ext.dropdown_selected - 1
                    };
                    scroll_handle_to_index(&ext.dropdown_scroll, ext.dropdown_selected, 31.0, 220.0);
                }
            }
            cx.notify();
            return true;
        }
        if input.key == "Enter" {
            let pick = match &self.mode {
                LauncherMode::Extension(ext) => {
                    filtered.get(ext.dropdown_selected).map(|o| o.value.clone())
                }
                _ => None,
            };
            if let Some(val) = pick {
                self.extension_select_dropdown_value(val, cx);
            }
            return true;
        }
        if input.key == "Backspace" {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.dropdown_filter.pop();
                ext.dropdown_selected = 0;
                ext.dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
            }
            cx.notify();
            return true;
        }
        if !input.ctrl && !input.alt && !input.meta {
            if let Some(ch) = input.produced.as_deref().filter(|s| !s.is_empty()) {
                if let LauncherMode::Extension(ext) = &mut self.mode {
                    ext.dropdown_filter.push_str(ch);
                    ext.dropdown_selected = 0;
                    ext.dropdown_scroll.set_offset(point(px(0.0), px(0.0)));
                }
                cx.notify();
            }
        }
        true
    }

    fn filtered_dropdown_options(&self) -> Vec<DropdownOption> {
        let LauncherMode::Extension(ext) = &self.mode else {
            return Vec::new();
        };
        let Some(dd) = ext.current_dropdown(self.colours.light) else {
            return Vec::new();
        };
        let needle = ext.dropdown_filter.trim().to_lowercase();
        if needle.is_empty() {
            dd.options
        } else {
            dd.options
                .into_iter()
                .filter(|o| o.title.to_lowercase().contains(&needle))
                .collect()
        }
    }

    fn extension_select_dropdown_value(&mut self, val: String, cx: &mut Context<Self>) {
        let light = self.colours.light;
        let (persist, fire) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return;
            };
            let dd = ext.current_dropdown(light);
            let is_controlled = dd.as_ref().is_some_and(|d| d.value.is_some());
            if !is_controlled {
                ext.dropdown_value = Some(val.clone());
            }
            ext.dropdown_open = false;
            ext.dropdown_filter.clear();
            ext.selected = 0;
            ext.scroll_top = 0.0;
            let persist = dd.as_ref().and_then(|d| {
                if d.store_value {
                    let key = d
                        .name
                        .clone()
                        .unwrap_or_else(|| DEFAULT_DROPDOWN_STORE_KEY.to_string());
                    ext.stored_fields
                        .insert(key.clone(), Value::String(val.clone()));
                    Some((ext.extension.clone(), ext.command.clone(), key))
                } else {
                    None
                }
            });
            let fire = dd
                .and_then(|d| d.on_change)
                .map(|h| (ext.session.clone(), h));
            (persist, fire)
        };
        if let Some((extension, command, id)) = persist {
            self.brain
                .remember_extension_field(extension, command, id, Value::String(val.clone()));
        }
        if let Some((session, handler)) = fire {
            self.extension_fire_handler(session, handler, Some(json!([val])), cx);
        }
        cx.notify();
    }

    pub(crate) fn render_extension_header_right(
        &mut self,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (loading, dropdown, active_val, form_link) = match &self.mode {
            LauncherMode::Extension(ext) => {
                let top = ext.tree.top();
                let sp = search_props(top);
                let dd = ext.current_dropdown(colours.light);
                let link = top.and_then(|top| form_link_accessory_of(&ext.tree, top));
                (
                    (sp.loading || top.is_none()) && ext.crashed.is_none(),
                    dd,
                    ext.dropdown_value.clone(),
                    link,
                )
            }
            _ => return div().into_any_element(),
        };

        let mut row = div().flex_none().flex().items_center().gap(px(8.0));

        if loading {
            row = row.child(
                div()
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(6.0))
                    .bg(colours.accent.opacity(0.14))
                    .border_1()
                    .border_color(colours.accent.opacity(0.32))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(div().size(px(6.0)).rounded(px(3.0)).bg(colours.accent))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child("Loading"),
                    ),
            );
        }

        if let Some((text, target)) = form_link {
            let label = if text.is_empty() {
                target.clone()
            } else {
                text
            };
            row = row.child(
                div()
                    .id("ext-form-link-accessory")
                    .h(px(26.0))
                    .px(px(9.0))
                    .rounded(px(7.0))
                    .bg(colours.chip)
                    .border_1()
                    .border_color(colours.hairline_strong)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("open extension form link", || {
                            let url = target.clone();
                            view.extension_run_builtin(
                                "Action.OpenInBrowser".to_string(),
                                json!({ "url": url }),
                                cx,
                            );
                        })
                    }))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .child(label),
                    )
                    .child(div().text_size(px(10.5)).text_color(colours.meta).child("↗")),
            );
        }

        if let Some(dd) = dropdown {
            let current = dd
                .value
                .as_deref()
                .or(active_val.as_deref())
                .and_then(|v| dd.options.iter().find(|o| o.value == v))
                .or_else(|| dd.options.first());
            let label = current.map(|o| o.title.clone()).unwrap_or_else(|| {
                if dd.tooltip.is_empty() {
                    "Filter".to_string()
                } else {
                    dd.tooltip.clone()
                }
            });
            let icon_el = current.and_then(|o| o.icon.as_ref()).map(|ic| {
                let asset = self.resolve_ext_icon_asset_state(ic, cx);
                render_ext_icon_resolved(ic, 14.0, &label, asset, &mut self.icons, colours)
            });
            let caret = render_phosphor_mark(
                "caret-down",
                11.0,
                colours.meta,
                colours.light,
                &mut self.icons,
            );
            let is_open = matches!(&self.mode, LauncherMode::Extension(ext) if ext.dropdown_open);
            row = row.child(
                div()
                    .id("ext-dropdown-trigger")
                    .h(px(26.0))
                    .max_w(px(200.0))
                    .px(px(9.0))
                    .rounded(px(7.0))
                    .bg(if is_open {
                        colours.selected
                    } else {
                        colours
                            .spectral
                            .map(|s| s.elevated)
                            .unwrap_or(colours.chip)
                    })
                    .border_1()
                    .border_color(if is_open {
                        colours.accent
                    } else {
                        colours.hairline_strong
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                        guard("toggle extension dropdown", || {
                            let light = view.colours.light;
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                let next_open = !ext.dropdown_open;
                                ext.dropdown_open = next_open;
                                ext.dropdown_filter.clear();
                                ext.actions_open = false;
                                if next_open {
                                    let idx = ext
                                        .current_dropdown(light)
                                        .and_then(|dd| {
                                            let active = dd
                                                .value
                                                .as_deref()
                                                .or(ext.dropdown_value.as_deref())?;
                                            dd.options.iter().position(|o| o.value == active)
                                        })
                                        .unwrap_or(0);
                                    ext.dropdown_selected = idx;
                                }
                            }
                            cx.notify();
                        })
                    }))
                    .children(icon_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .truncate()
                            .child(label),
                    )
                    .child(caret.unwrap_or_else(|| {
                        div()
                            .flex_none()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child("▾")
                            .into_any_element()
                    })),
            );
        }

        row.into_any_element()
    }

    pub(crate) fn render_extension(
        &mut self,
        viewport: f32,
        across: f32,
        colours: &RowColours,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            crashed,
            top_node,
            rows,
            loading,
            has_more,
            hud,
            detail_scroll,
            meta_scroll,
            ext_slug,
        ) = {
            let LauncherMode::Extension(ext) = &mut self.mode else {
                return div().into_any_element();
            };
            ext.viewport = viewport;
            ext.across = across;
            let top = ext.tree.top().cloned();
            let sp = search_props(top.as_ref());
            let has_more = top
                .as_ref()
                .and_then(pagination_of)
                .is_some_and(|p| p.has_more);
            let rows = ext.visible_rows();
            let loading = (sp.loading || top.is_none()) && ext.crashed.is_none();
            (
                ext.crashed.clone(),
                top,
                rows,
                loading,
                has_more,
                ext.hud.clone(),
                ext.detail_scroll.clone(),
                ext.meta_scroll.clone(),
                ext.extension.clone(),
            )
        };

        let body = if let Some(reason) = crashed {
            self.render_extension_crashed(&reason, &ext_slug, viewport, colours, cx)
        } else if let Some(node) = top_node {
            match root_kind(&node) {
                RootKind::List => self.render_extension_list(
                    node.id, &rows, loading, has_more, viewport, colours, cx,
                ),
                RootKind::Grid => self.render_extension_grid(
                    grid::GridRenderSpec {
                        root_id: node.id,
                        loading,
                        has_more,
                        viewport,
                        across,
                    },
                    &rows,
                    colours,
                    cx,
                ),
                RootKind::Detail => self.render_extension_detail_view(
                    &node,
                    false,
                    viewport,
                    &detail_scroll,
                    &meta_scroll,
                    colours,
                    cx,
                ),
                RootKind::Form => {
                    self.render_extension_form(node.id, viewport, colours, window, cx)
                }
                RootKind::Unknown(tag) => div()
                    .w_full()
                    .h(px(viewport))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.text)
                            .child(format!("Unsupported extension view: {tag}")),
                    )
                    .into_any_element(),
            }
        } else {
            self.render_extension_empty_view(None, true, viewport, colours, cx)
        };

        let now = cx.background_executor().now();
        let loading_started = if loading {
            let started = match &mut self.mode {
                LauncherMode::Extension(ext) => {
                    if ext.loading_started.is_none() {
                        ext.loading_started = Some(now);
                    }
                    ext.loading_started.unwrap_or(now)
                }
                _ => now,
            };
            if !self.reduce_motion() && self.up && !self.sweep_still {
                window.request_animation_frame();
            }
            Some(started)
        } else {
            if let LauncherMode::Extension(ext) = &mut self.mode {
                ext.loading_started = None;
            }
            None
        };

        let loading_bar = loading_started.map(|started| {
            let track_w = (across - 16.0).max(80.0);
            let still = self.reduce_motion() || self.sweep_still;
            let (left, width, alpha) = flashrail_core::launcher::updates::bar_piece(
                track_w,
                None,
                still,
                now.duration_since(started),
            );
            let fill = if colours.light {
                colours.accent_bright
            } else {
                colours.accent
            };
            let peak = if colours.light { alpha } else { alpha * 0.65 };
            let piece = if still {
                div()
                    .id("ext-loading-bar-piece")
                    .absolute()
                    .top_0()
                    .left(px(left))
                    .h_full()
                    .w(px(width))
                    .rounded_full()
                    .bg(fill.opacity(peak))
            } else {
                div()
                    .id("ext-loading-bar-piece")
                    .absolute()
                    .top_0()
                    .left(px(left))
                    .h_full()
                    .w(px(width))
                    .flex()
                    .child(div().flex_1().h_full().bg(gpui_kit::linear_gradient(
                        90.,
                        gpui_kit::linear_color_stop(fill.opacity(0.0), 0.),
                        gpui_kit::linear_color_stop(fill.opacity(peak), 1.),
                    )))
                    .child(div().flex_1().h_full().bg(gpui_kit::linear_gradient(
                        90.,
                        gpui_kit::linear_color_stop(fill.opacity(peak), 0.),
                        gpui_kit::linear_color_stop(fill.opacity(0.0), 1.),
                    )))
            };
            div()
                .id("ext-loading-bar")
                .absolute()
                .top_0()
                .left(px(8.0))
                .right(px(8.0))
                .h(px(2.0))
                .overflow_hidden()
                .rounded_full()
                .bg(colours.accent.opacity(0.05))
                .child(piece)
        });

        let hud_overlay = hud.map(|text| {
            div()
                .absolute()
                .bottom(px(14.0))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(7.0))
                        .rounded(px(999.0))
                        .bg(colours.menu_fill)
                        .border_1()
                        .border_color(colours.hairline_strong)
                        .shadow(popover_shadow(colours))
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.text)
                        .child(text),
                )
        });

        div()
            .w_full()
            .h(px(viewport))
            .relative()
            .overflow_hidden()
            .child(body)
            .children(loading_bar)
            .children(hud_overlay)
            .into_any_element()
    }

    pub(crate) fn render_extension_popovers(
        &mut self,
        frame_height: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (actions_open, dropdown_open, form_dropdown_open) = match &self.mode {
            LauncherMode::Extension(ext) => (
                ext.actions_open,
                ext.dropdown_open,
                ext.form_open_dropdown.is_some(),
            ),
            _ => return None,
        };
        let viewport = (frame_height - SEARCH_HEIGHT - 1.0 - foot::FOOT_ROOM).max(160.0);
        if actions_open {
            return Some(self.render_extension_action_panel(frame_height, viewport, colours, cx));
        }
        if dropdown_open {
            return Some(
                self.render_extension_dropdown_popover(frame_height, viewport, colours, cx),
            );
        }
        if form_dropdown_open {
            return Some(self.render_form_dropdown_popover(frame_height, viewport, colours, cx));
        }
        None
    }

    fn render_extension_crashed(
        &mut self,
        reason: &str,
        slug: &str,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let slug_cfg = slug.to_string();
        div()
            .w_full()
            .h(px(viewport))
            .px(px(32.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.0))
            .child(
                div()
                    .size(px(44.0))
                    .rounded(px(11.0))
                    .bg(colours.danger_text.opacity(0.14))
                    .border_1()
                    .border_color(colours.danger_text.opacity(0.30))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(colours.danger_text)
                    .child("!"),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(colours.text)
                    .child("Extension stopped unexpectedly"),
            )
            .child(
                div()
                    .max_w(px(440.0))
                    .text_center()
                    .text_size(px(12.5))
                    .line_height(px(18.0))
                    .text_color(colours.meta)
                    .child(reason.to_string()),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("ext-crash-retry")
                            .h(px(30.0))
                            .px(px(12.0))
                            .rounded(px(7.0))
                            .bg(colours.selected)
                            .border_1()
                            .border_color(colours.hairline_strong)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                guard("retry crashed extension", || {
                                    view.extension_relaunch_crashed(window, cx);
                                })
                            }))
                            .child("Try Again"),
                    )
                    .when(!slug.is_empty(), |d| {
                        d.child(
                            div()
                                .id("ext-crash-configure")
                                .h(px(30.0))
                                .px(px(12.0))
                                .rounded(px(7.0))
                                .bg(colours.chip)
                                .border_1()
                                .border_color(colours.hairline_strong)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, _| {
                                    guard("configure crashed extension", || {
                                        let s = slug_cfg.clone();
                                        view.brain.open_settings(Some(format!("extensions:{s}")));
                                    })
                                }))
                                .child("Configure Extension"),
                        )
                    })
                    .child(
                        div()
                            .id("ext-crash-back")
                            .h(px(30.0))
                            .px(px(12.0))
                            .rounded(px(7.0))
                            .bg(colours.chip)
                            .border_1()
                            .border_color(colours.hairline_strong)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.text)
                            .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                guard("back from crashed extension", || {
                                    view.exit_subview_to_root(window, cx);
                                })
                            }))
                            .child("Back to Search"),
                    ),
            )
            .into_any_element()
    }

    fn render_extension_action_panel(
        &mut self,
        frame_height: f32,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (entries, selected, hovered, filter, submenu_title, scroll) = match &self.mode {
            LauncherMode::Extension(ext) => {
                let entries = ext.panel_entries();
                let clamped = ext.action_selected.min(entries.len().saturating_sub(1));
                (
                    entries,
                    clamped,
                    ext.hovered_action,
                    ext.action_filter.clone(),
                    ext.action_submenu_stack.last().cloned(),
                    ext.action_scroll.clone(),
                )
            }
            _ => return div().into_any_element(),
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_sec: Option<&str> = None;
        for (idx, entry) in entries.iter().enumerate() {
            if entry.section.as_deref() != last_sec {
                if last_sec.is_some() || !rows.is_empty() {
                    rows.push(
                        div()
                            .w_full()
                            .flex_none()
                            .h(px(1.0))
                            .my(px(4.0))
                            .bg(colours.hairline)
                            .into_any_element(),
                    );
                }
                last_sec = entry.section.as_deref();
                if let Some(sec) = last_sec {
                    rows.push(
                        div()
                            .w_full()
                            .flex_none()
                            .px(px(10.0))
                            .py(px(3.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(sec.to_string())
                            .into_any_element(),
                    );
                }
            }
            let is_sel = idx == selected;
            let is_hov = hovered == Some(idx);
            let row_bg = if is_sel {
                colours.selected
            } else if is_hov {
                colours.hover
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            };
            let title_ink = if entry.destructive {
                colours.danger_text
            } else {
                colours.text
            };
            let icon_el = entry.icon(colours.light).map(|ic| {
                let asset = self.resolve_ext_icon_asset_state(&ic, cx);
                render_ext_icon_resolved(&ic, 15.0, &entry.title, asset, &mut self.icons, colours)
            });
            let caps = if let Some(sc) = entry.shortcut.as_ref() {
                chord_caps(&shortcut_keys(sc), *colours, true)
            } else if idx == 0 && entry.submenu.is_empty() && entry.is_runnable() {
                chord_caps(&["Enter".to_string()], *colours, true)
            } else {
                Vec::new()
            };
            let has_sub = !entry.submenu.is_empty();
            let action_clone = entry.clone();
            rows.push(
                div()
                    .id(("ext-action-row", idx))
                    .w_full()
                    .flex_none()
                    .h(px(32.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(row_bg)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover extension action", || {
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                if *over {
                                    ext.hovered_action = Some(idx);
                                } else if ext.hovered_action == Some(idx) {
                                    ext.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("click extension action", || {
                            let act = action_clone.clone();
                            if act.submenu.is_empty() {
                                if let LauncherMode::Extension(ext) = &mut view.mode {
                                    ext.actions_open = false;
                                    ext.action_filter.clear();
                                    ext.action_submenu_stack.clear();
                                }
                            }
                            view.extension_execute_action(act, window, cx);
                        })
                    }))
                    .children(icon_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.5))
                            .font_weight(if is_sel {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(title_ink)
                            .truncate()
                            .child(entry.title.clone()),
                    )
                    .when(!caps.is_empty(), |d| {
                        d.child(div().flex_none().flex().items_center().gap(px(3.0)).children(caps))
                    })
                    .when(has_sub, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .child("›"),
                        )
                    })
                    .into_any_element(),
            );
        }

        let max_h = (viewport - 20.0).clamp(160.0, 340.0);
        div()
            .id("ext-actions-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(frame_height))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension actions on scrim click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.actions_open = false;
                            ext.action_filter.clear();
                            ext.action_submenu_stack.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension actions on scrim right click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.actions_open = false;
                            ext.action_filter.clear();
                            ext.action_submenu_stack.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension actions on scrim middle click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.actions_open = false;
                            ext.action_filter.clear();
                            ext.action_submenu_stack.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .child(
                div()
                    .id("ext-actions-popover")
                    .absolute()
                    .bottom(px(foot::FOOT_ROOM + 8.0))
                    .right(px(8.0))
                    .w(px(304.0))
                    .max_h(px(max_h))
                    .rounded(px(10.0))
                    .bg(colours.menu_fill)
                    .border_1()
                    .border_color(colours.hairline_strong)
                    .shadow(popover_shadow(colours))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        guard("keep extension actions open", || cx.stop_propagation())
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        guard("keep extension actions open on right click", || {
                            cx.stop_propagation()
                        })
                    })
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                        guard("keep extension actions open on middle click", || {
                            cx.stop_propagation()
                        })
                    })
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(10.0))
                            .right(px(10.0))
                            .h(px(1.0))
                            .bg(colours.card.lit),
                    )
                    .when_some(submenu_title, |d, sub_title| {
                        d.child(
                            div()
                                .id("ext-action-submenu-back")
                                .w_full()
                                .flex_none()
                                .h(px(30.0))
                                .px(px(15.0))
                                .border_b_1()
                                .border_color(colours.hairline)
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("pop extension action submenu", || {
                                        if let LauncherMode::Extension(ext) = &mut view.mode {
                                            ext.action_submenu_stack.pop();
                                            ext.action_filter.clear();
                                            ext.action_selected = 0;
                                        }
                                        cx.notify();
                                    })
                                }))
                                .child(div().text_size(px(11.5)).text_color(colours.meta).child("←"))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(colours.text)
                                        .child(sub_title),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("ext-action-list")
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .child(
                                div()
                                    .w_full()
                                    .p(px(5.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .when(rows.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py(px(14.0))
                                                .text_center()
                                                .text_size(px(12.0))
                                                .text_color(colours.meta)
                                                .child("No matching actions"),
                                        )
                                    })
                                    .children(rows),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex_none()
                            .h(px(32.0))
                            .px(px(15.0))
                            .border_t_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .text_color(if filter.is_empty() {
                                colours.meta
                            } else {
                                colours.text
                            })
                            .child(if filter.is_empty() {
                                "Search for actions...".to_string()
                            } else {
                                filter
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_extension_dropdown_popover(
        &mut self,
        frame_height: f32,
        viewport: f32,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let options = self.filtered_dropdown_options();
        let (selected, hovered, active_val, filter, scroll) = match &self.mode {
            LauncherMode::Extension(ext) => {
                let controlled = ext
                    .current_dropdown(colours.light)
                    .and_then(|d| d.value);
                (
                    ext.dropdown_selected.min(options.len().saturating_sub(1)),
                    ext.hovered_dropdown,
                    controlled.or_else(|| ext.dropdown_value.clone()),
                    ext.dropdown_filter.clone(),
                    ext.dropdown_scroll.clone(),
                )
            }
            _ => return div().into_any_element(),
        };

        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_sec: Option<&str> = None;
        for (idx, opt) in options.iter().enumerate() {
            if opt.section.as_deref() != last_sec {
                last_sec = opt.section.as_deref();
                if let Some(sec) = last_sec {
                    rows.push(
                        div()
                            .w_full()
                            .flex_none()
                            .px(px(10.0))
                            .pt(px(5.0))
                            .pb(px(2.0))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.meta)
                            .child(sec.to_string())
                            .into_any_element(),
                    );
                }
            }
            let is_sel = idx == selected;
            let is_hov = hovered == Some(idx);
            let is_active = active_val.as_deref() == Some(opt.value.as_str());
            let icon_el = opt.icon.as_ref().map(|ic| {
                let asset = self.resolve_ext_icon_asset_state(ic, cx);
                render_ext_icon_resolved(ic, 14.0, &opt.title, asset, &mut self.icons, colours)
            });
            let val_pick = opt.value.clone();
            rows.push(
                div()
                    .id(("ext-dd-opt", idx))
                    .w_full()
                    .flex_none()
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(if is_sel {
                        colours.selected
                    } else if is_hov {
                        colours.hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover extension dropdown option", || {
                            if let LauncherMode::Extension(ext) = &mut view.mode {
                                if *over {
                                    ext.hovered_dropdown = Some(idx);
                                } else if ext.hovered_dropdown == Some(idx) {
                                    ext.hovered_dropdown = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("click extension dropdown option", || {
                            let v = val_pick.clone();
                            view.extension_select_dropdown_value(v, cx);
                        })
                    }))
                    .children(icon_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.0))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(colours.text)
                            .truncate()
                            .child(opt.title.clone()),
                    )
                    .when(is_active, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(colours.accent)
                                .child("✓"),
                        )
                    })
                    .into_any_element(),
            );
        }

        let max_h = (viewport - 20.0).clamp(140.0, 300.0);
        div()
            .id("ext-dd-scrim")
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .h(px(frame_height))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension dropdown on scrim click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.dropdown_open = false;
                            ext.dropdown_filter.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension dropdown on scrim right click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.dropdown_open = false;
                            ext.dropdown_filter.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close extension dropdown on scrim middle click", || {
                        cx.stop_propagation();
                        if let LauncherMode::Extension(ext) = &mut view.mode {
                            ext.dropdown_open = false;
                            ext.dropdown_filter.clear();
                        }
                        cx.notify();
                    })
                }),
            )
            .child(
                div()
                    .id("ext-dd-popover")
                    .absolute()
                    .top(px(SEARCH_HEIGHT + 6.0))
                    .right(px(8.0))
                    .w(px(236.0))
                    .max_h(px(max_h))
                    .rounded(px(10.0))
                    .bg(colours.menu_fill)
                    .border_1()
                    .border_color(colours.hairline_strong)
                    .shadow(popover_shadow(colours))
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        guard("keep extension dropdown open", || cx.stop_propagation())
                    })
                    .on_mouse_down(MouseButton::Right, |_, _, cx| {
                        guard("keep extension dropdown open on right click", || {
                            cx.stop_propagation()
                        })
                    })
                    .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                        guard("keep extension dropdown open on middle click", || {
                            cx.stop_propagation()
                        })
                    })
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left(px(10.0))
                            .right(px(10.0))
                            .h(px(1.0))
                            .bg(colours.card.lit),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex_none()
                            .h(px(30.0))
                            .px(px(15.0))
                            .border_b_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .text_color(if filter.is_empty() {
                                colours.meta
                            } else {
                                colours.text
                            })
                            .child(if filter.is_empty() {
                                "Filter options...".to_string()
                            } else {
                                filter
                            }),
                    )
                    .child(
                        div()
                            .id("ext-dd-list")
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&scroll)
                            .child(
                                div()
                                    .w_full()
                                    .p(px(5.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .when(rows.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .py(px(12.0))
                                                .text_center()
                                                .text_size(px(11.5))
                                                .text_color(colours.meta)
                                                .child("No matching options"),
                                        )
                                    })
                                    .children(rows),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(crate) fn render_extension_chin(
        &mut self,
        colours: &RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (
            ext_title,
            is_crashed,
            toast,
            notice,
            notice_is_error,
            primary_title,
            is_form,
            actions_open,
        ) = match &self.mode {
            LauncherMode::Extension(ext) => {
                let is_crashed = ext.crashed.is_some();
                let actions = ext.active_actions();
                let is_form = matches!(ext.root_kind(), Some(RootKind::Form));
                let primary = if is_crashed {
                    None
                } else if is_form {
                    actions
                        .iter()
                        .find(|a| a.tag == "Action.SubmitForm")
                        .or_else(|| actions.iter().find(|a| a.is_runnable()))
                        .map(|a| a.title.clone())
                } else {
                    actions
                        .iter()
                        .find(|a| a.is_runnable())
                        .map(|a| a.title.clone())
                };
                (
                    ext.extension_title.clone(),
                    is_crashed,
                    ext.toast.clone(),
                    ext.status_notice.clone(),
                    ext.status_notice_is_error,
                    primary,
                    is_form,
                    ext.actions_open,
                )
            }
            _ => return div().into_any_element(),
        };

        if is_crashed {
            let enter_caps = chord_caps(&["Enter".to_string()], *colours, false);
            let reload_caps = chord_caps(&["Ctrl".to_string(), "R".to_string()], *colours, false);
            return foot::split_row(
                colours,
                ("ext-foot", "ext-keys"),
                div()
                    .truncate()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(colours.footer)
                    .child(ext_title),
                div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("ext-chin-crash-back")
                                .h(px(26.0))
                                .px(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("chin crash back", || {
                                        view.exit_subview_to_root(window, cx);
                                    })
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child("Back to Search"),
                                )
                                .children(enter_caps),
                        )
                        .child(div().w(px(1.0)).h(px(14.0)).bg(colours.hairline_strong))
                        .child(
                            div()
                                .id("ext-chin-crash-retry")
                                .h(px(26.0))
                                .px(px(6.0))
                                .rounded(px(6.0))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                    guard("chin crash retry", || {
                                        view.extension_relaunch_crashed(window, cx);
                                    })
                                }))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.footer)
                                        .child("Try Again"),
                                )
                                .children(reload_caps),
                        ),
            )
            .into_any_element();
        }

        let show_notice = notice.is_some();
        let compact_right_for_toast = !show_notice
            && toast
                .as_ref()
                .is_some_and(|t| !t.message.is_empty() && !t.actions.is_empty());
        let has_toast = !show_notice && toast.is_some();

        let left_slot: AnyElement = if let Some(msg) = notice {
            let ink = if notice_is_error {
                colours.danger_text
            } else {
                colours.meta
            };
            div()
                .id("ext-chin-notice")
                .min_w_0()
                .text_size(px(11.5))
                .font_weight(if notice_is_error {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(ink)
                .truncate()
                .child(msg)
                .into_any_element()
        } else if let Some(t) = toast {
            let dot_color: Hsla = match t.style.to_ascii_lowercase().as_str() {
                "success" => {
                    if colours.light {
                        rgb(0x166534).into()
                    } else {
                        rgb(0x4ADE80).into()
                    }
                }
                "failure" => {
                    if colours.light {
                        rgb(0x991B1B).into()
                    } else {
                        colours.danger_text
                    }
                }
                _ => colours.accent,
            };
            let btn_els: Vec<AnyElement> = t
                .actions
                .into_iter()
                .enumerate()
                .map(|(idx, act)| {
                    let act_click = act.clone();
                    div()
                        .id(("ext-toast-act", idx))
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(colours.chip)
                        .border_1()
                        .border_color(colours.hairline_strong)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.text)
                        .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                            guard("click extension toast action", || {
                                let a = act_click.clone();
                                view.extension_execute_action(a, window, cx);
                            })
                        }))
                        .child(act.title)
                        .into_any_element()
                })
                .collect();

            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().size(px(7.0)).flex_none().rounded(px(3.5)).bg(dot_color))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colours.text)
                        .child(t.title),
                )
                .when(!t.message.is_empty(), |d| {
                    d.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .truncate()
                            .child(t.message),
                    )
                })
                .children(btn_els)
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    div()
                        .size(px(16.0))
                        .flex_none()
                        .rounded(px(4.0))
                        .bg(colours.tile)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colours.tile_text)
                        .child(
                            ext_title
                                .chars()
                                .next()
                                .unwrap_or('E')
                                .to_ascii_uppercase()
                                .to_string(),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colours.footer)
                        .truncate()
                        .child(ext_title),
                )
                .into_any_element()
        };

        let primary_caps = if is_form {
            chord_caps(&["Ctrl".to_string(), "Enter".to_string()], *colours, false)
        } else {
            chord_caps(&["Enter".to_string()], *colours, false)
        };
        let actions_caps = chord_caps(
            &footer::keycaps(&footer::actions_chord(&self.keys.navigation)),
            *colours,
            false,
        );

        foot::split_row(
            colours,
            ("ext-foot", "ext-keys"),
            left_slot,
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .when(has_toast, |d| {
                    d.child(div().w(px(1.0)).h(px(14.0)).flex_none().bg(colours.hairline_strong))
                })
                .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .when(!compact_right_for_toast, |d| {
                        d.when_some(primary_title, |d, label| {
                            d.child(
                                div()
                                    .id("ext-chin-primary")
                                    .h(px(26.0))
                                    .px(px(6.0))
                                    .rounded(px(6.0))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| {
                                        guard("click extension primary action", || {
                                            view.extension_run_primary_action(window, cx);
                                        })
                                    }))
                                    .child(
                                        div()
                                            .max_w(px(170.0))
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(colours.text)
                                            .truncate()
                                            .child(label),
                                    )
                                    .children(primary_caps),
                            )
                            .child(div().w(px(1.0)).h(px(14.0)).bg(colours.hairline_strong))
                        })
                    })
                    .child(
                        div()
                            .id("ext-chin-actions")
                            .h(px(26.0))
                            .px(px(6.0))
                            .rounded(px(6.0))
                            .bg(if actions_open {
                                colours.chip
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("toggle extension action panel", || {
                                    if let LauncherMode::Extension(ext) = &mut view.mode {
                                        ext.actions_open = !ext.actions_open;
                                        ext.action_filter.clear();
                                        ext.action_selected = 0;
                                        ext.action_submenu_stack.clear();
                                        ext.dropdown_open = false;
                                        ext.form_open_dropdown = None;
                                        ext.form_dropdown_filter.clear();
                                        ext.hovered_form_dropdown = None;
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.footer)
                                    .child("Actions"),
                            )
                            .children(actions_caps),
                    ),
                ),
        )
        .into_any_element()
    }

    pub fn permission_settle_gen(&self) -> Option<u64> {
        self.permission_ask.as_ref().map(|p| p.settle_gen)
    }

    pub fn show_permission_ask(&mut self, asking: Option<Asking>, cx: &mut Context<Self>) {
        match asking {
            Some(ask) => {
                let same = self
                    .permission_ask
                    .as_ref()
                    .is_some_and(|cur| cur.asking.id == ask.id);
                if !same {
                    self.permission_ask = Some(PermissionAskState {
                        asking: ask,
                        card: question::Card::new(0),
                        hovered_allow: None,
                        settle_gen: 0,
                    });
                }
            }
            None => {
                self.permission_ask = None;
            }
        }
        self.settle(cx);
        cx.notify();
    }

    pub(crate) fn arm_permission_settle_redraw(&mut self, now: Instant, cx: &mut Context<Self>) {
        let Some(state) = self.permission_ask.as_mut() else {
            return;
        };
        let Some(shown_at) = state.card.shown_at else {
            return;
        };
        if state.card.settled(now) {
            return;
        }
        let anchor = match state.card.last_key {
            Some(k) if k > shown_at => k,
            _ => shown_at,
        };
        let elapsed = now.saturating_duration_since(anchor);
        let wait = question::SETTLE
            .saturating_sub(elapsed)
            .saturating_add(Duration::from_millis(5));
        state.settle_gen = state.settle_gen.wrapping_add(1);
        let gen = state.settle_gen;
        let id = state.asking.id.clone();
        cx.spawn(async move |weak, cx| {
            polled("permission card settle redraw", async move {
                cx.background_executor().timer(wait).await;
                let _ = weak.update(cx, |view, cx| {
                    if view
                        .permission_ask
                        .as_ref()
                        .is_some_and(|cur| cur.asking.id == id && cur.settle_gen == gen)
                    {
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn permission_click(&mut self, which: Button, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let step = match self.permission_ask.as_mut() {
            Some(state) => match which {
                Button::Cancel => CardStep::Press(CardAnswer::Cancelled),
                Button::Confirm => state.card.click(Button::Confirm, now),
            },
            None => return,
        };
        self.permission_step(step, cx);
    }

    pub(crate) fn permission_key(&mut self, input: &KeyInput, cx: &mut Context<Self>) -> bool {
        let now = cx.background_executor().now();
        let step = match self.permission_ask.as_mut() {
            Some(state) => state.card.key(input, now),
            None => return false,
        };
        let dismissed = matches!(step, CardStep::Press(_));
        self.permission_step(step, cx);
        if !dismissed {
            self.arm_permission_settle_redraw(now, cx);
        }
        true
    }

    fn permission_step(&mut self, step: CardStep, cx: &mut Context<Self>) {
        match step {
            CardStep::Nothing => cx.notify(),
            CardStep::Focus(_) => cx.notify(),
            CardStep::Press(answer) => {
                if let Some(state) = self.permission_ask.take() {
                    self.brain
                        .ai_decide(state.asking.id, answer == CardAnswer::Confirmed);
                    self.settle(cx);
                    cx.notify();
                }
            }
        }
    }

    pub(crate) fn render_permission_card(
        &mut self,
        frame_height: f32,
        across: f32,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let now = cx.background_executor().now();
        let (ask, settled, focus_btn, hovered) = {
            let state = self.permission_ask.as_ref()?;
            (
                state.asking.clone(),
                state.card.settled(now),
                state.card.focus,
                state.hovered_allow,
            )
        };
        let inks = self.colours.card;
        let colours = self.colours;
        let effects = self.effects_on() && colours.spectral.is_some();
        let width = 496.0_f32.min((across - 40.0).max(260.0));

        let focus_allow = focus_btn == Button::Confirm;
        let focus_shadow = |focused: bool| -> Option<Vec<BoxShadow>> {
            if !focused {
                return None;
            }
            let mut ring = vec![BoxShadow::new(px(0.0), px(0.0), inks.focus).spread_radius(px(1.5))];
            if effects {
                ring.push(
                    BoxShadow::new(px(-2.0), px(0.0), inks.focus_left).blur_radius(px(6.0)),
                );
                ring.push(
                    BoxShadow::new(px(2.0), px(0.0), inks.focus_right).blur_radius(px(6.0)),
                );
            }
            Some(ring)
        };

        let (allow_bg, allow_fg) = if !settled {
            (inks.quiet, inks.note)
        } else if focus_allow {
            (
                if hovered == Some(true) {
                    inks.primary_hover
                } else {
                    inks.primary
                },
                inks.primary_words,
            )
        } else {
            (
                if hovered == Some(true) {
                    inks.quiet_hover
                } else {
                    inks.quiet
                },
                inks.quiet_words,
            )
        };
        let (deny_bg, deny_fg) = if !focus_allow {
            (
                if hovered == Some(false) {
                    inks.primary_hover
                } else {
                    inks.primary
                },
                inks.primary_words,
            )
        } else {
            (
                if hovered == Some(false) {
                    inks.quiet_hover
                } else {
                    inks.quiet
                },
                inks.quiet_words,
            )
        };

        let warn_ink: Hsla = if colours.light {
            rgb(0x854D0E).into()
        } else {
            rgb(0xFACC15).into()
        };
        let warn_icon = ask.instead.as_ref().and_then(|_| {
            render_phosphor_mark("warning", 14.0, warn_ink, colours.light, &mut self.icons)
        });

        let aria = question::announced(
            &ask.title,
            &ask.touches,
            if focus_allow { "Allow" } else { "Deny" },
        );

        let card = div()
            .id("permission-card")
            .track_focus(&self.card_focus)
            .role(Role::Dialog)
            .aria_label(aria)
            .w(px(width))
            .relative()
            .p(px(20.0))
            .rounded(px(12.0))
            .bg(inks.face)
            .shadow(vec![
                BoxShadow::new(px(0.0), px(0.0), inks.ring).spread_radius(px(1.0)),
                BoxShadow::new(px(0.0), px(12.0), colours.menu_drop).blur_radius(px(28.0)),
            ])
            .flex()
            .flex_col()
            .gap(px(10.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                guard("keep permission card", || cx.stop_propagation())
            })
            .child(
                div()
                    .absolute()
                    .top(px(-1.0))
                    .left(px(12.0))
                    .right(px(12.0))
                    .h(px(1.0))
                    .bg(inks.lit),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(colours.accent.opacity(0.16))
                            .border_1()
                            .border_color(colours.accent.opacity(0.32))
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.accent)
                            .child("PERMISSION"),
                    )
                    .when(!ask.subject.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(15.0))
                                .text_color(inks.note)
                                .truncate()
                                .child(ask.subject.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(15.0))
                    .line_height(px(21.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(inks.title)
                    .child(ask.title.clone()),
            )
            .when(!ask.touches.is_empty(), |d| {
                d.child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(if colours.light {
                            hsla(0.0, 0.0, 0.0, 0.035)
                        } else {
                            hsla(0.0, 0.0, 1.0, 0.04)
                        })
                        .border_1()
                        .border_color(colours.hairline)
                        .text_size(px(12.0))
                        .line_height(px(17.5))
                        .text_color(inks.text)
                        .child(ask.touches.clone()),
                )
            })
            .when_some(ask.instead.clone(), |d, instead| {
                d.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(warn_ink.opacity(0.12))
                        .border_1()
                        .border_color(warn_ink.opacity(0.28))
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .children(warn_icon.map(|ic| div().pt(px(1.5)).child(ic)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(11.5))
                                .line_height(px(16.5))
                                .text_color(warn_ink)
                                .child(instead),
                        ),
                )
            })
            .when_some(ask.lasting.clone(), |d, lasting| {
                d.child(
                    div()
                        .text_size(px(11.5))
                        .line_height(px(16.5))
                        .text_color(inks.note)
                        .child(lasting),
                )
            })
            .child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(inks.note)
                            .child("Tab switch · Enter confirm · Esc deny"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("permission-allow")
                                    .h(px(32.0))
                                    .px(px(14.0))
                                    .rounded(px(7.0))
                                    .bg(allow_bg)
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .when_some(focus_shadow(focus_allow), |d, s| d.shadow(s))
                                    .when(settled, |d| d.cursor_pointer())
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(allow_fg)
                                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                        guard("hover permission allow", || {
                                            if let Some(st) = view.permission_ask.as_mut() {
                                                st.hovered_allow =
                                                    if *over { Some(true) } else { None };
                                                cx.notify();
                                            }
                                        })
                                    }))
                                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                        guard("allow permission card", || {
                                            view.permission_click(Button::Confirm, cx);
                                        })
                                    }))
                                    .child(if settled { "Allow" } else { "Allow..." }),
                            )
                            .child(
                                div()
                                    .id("permission-deny")
                                    .h(px(32.0))
                                    .px(px(14.0))
                                    .rounded(px(7.0))
                                    .bg(deny_bg)
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .when_some(focus_shadow(!focus_allow), |d, s| d.shadow(s))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.5))
                                    .font_weight(if !focus_allow {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(deny_fg)
                                    .on_hover(cx.listener(|view, over: &bool, _, cx| {
                                        guard("hover permission deny", || {
                                            if let Some(st) = view.permission_ask.as_mut() {
                                                st.hovered_allow =
                                                    if *over { Some(false) } else { None };
                                                cx.notify();
                                            }
                                        })
                                    }))
                                    .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                        guard("deny permission card", || {
                                            view.permission_click(Button::Cancel, cx);
                                        })
                                    }))
                                    .child("Deny"),
                            ),
                    ),
            );

        Some(
            div()
                .id("permission-scrim")
                .absolute()
                .top_0()
                .left_0()
                .w_full()
                .h(px(frame_height))
                .bg(inks.scrim)
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    guard("swallow click on permission scrim", || cx.stop_propagation())
                })
                .child(
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(card),
                )
                .into_any_element(),
        )
    }
}
