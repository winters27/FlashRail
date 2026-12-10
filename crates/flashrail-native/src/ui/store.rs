//! Embedded native GPUI **Extension Store** (`flashrail:store` and
//! `flashrail:store-updates`).
//!
//! Covers all 4 Store screens inside `LauncherView`:
//! 1. **Browse List**: scope switcher (`All` / `Installed` / `Updates`), category
//!    pill bar, Node/esbuild readiness banner, extension cards with live
//!    `StoreInstall` progress bars, download counts, `Update` / `Installed` badges,
//!    `Ctrl+T` scope cycling, `Ctrl+R` force refresh, `Ctrl+Shift+X` remove, and
//!    `Ctrl+K` Action Panel (`Copy Source Link`, `Remove`).
//! 2. **Extension Detail (`opened`)**: header, description, clickable screenshot
//!    gallery (`store_gallery`), commands list (marking non-runnable modes),
//!    categories, revision status, and `Install` / `Update` / `Remove` CTAs.
//! 3. **Capability Review (`deciding`)**: honest capability report from
//!    `store_prepare` ("What this code appears to be able to do", unmediated
//!    tags, secrets, npm packages, refused commands, `mac_only` / `api_warning`
//!    / `not_enforced`), `Install` (`Enter`) + `Cancel` (`Escape` -> `store_discard`),
//!    and pinned build progress bar.
//! 4. **Screenshot Lightbox (`enlarged`)**: click or `Escape` closes.

use std::time::{Duration, Instant};

use flashrail_core::extension_install::Progress;
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use flashrail_core::navigation::Move;
use flashrail_core::launcher::rows::Row as LauncherRow;
use flashrail_core::store::install::Preparation;
use flashrail_core::store::{Browse, Query, Row as StoreRow};
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, ClickEvent, Context, FontWeight, Hsla, MouseButton,
    MouseDownEvent, ScrollEvent, SharedString, Window,
};

use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{chord_caps, LauncherMode, LauncherView, RowColours, CHIN_HEIGHT};

const ROW_HEIGHT: f32 = 58.0;
const ROW_GAP: f32 = 3.0;
const ROW_STRIDE: f32 = ROW_HEIGHT + ROW_GAP;
const LIST_PAD_Y: f32 = 8.0;
const LIST_PAD_X: f32 = 8.0;
const REVIEW_SETTLE: Duration = Duration::from_millis(700);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreScope {
    All,
    Installed,
    Updates,
}

impl StoreScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Installed => "Installed",
            Self::Updates => "Updates",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Installed,
            Self::Installed => Self::Updates,
            Self::Updates => Self::All,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::All => Self::Updates,
            Self::Installed => Self::All,
            Self::Updates => Self::Installed,
        }
    }
}

/// Interactive state for the embedded Extension Store.
pub struct StoreState {
    pub scope: StoreScope,
    pub category: Option<String>,
    pub query: String,
    pub windows_only: bool,
    pub ready: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub browse: Option<Browse>,
    pub selected: usize,
    pub scroll_top: f32,
    pub viewport: f32,
    pub browse_gen: u64,
    pub prefs_gen: u64,
    pub missed_refresh: bool,

    /// Opened Extension Detail row (`Enter` on list).
    pub opened: Option<StoreRow>,
    pub gallery: Vec<String>,
    pub gallery_gen: u64,
    /// Enlarged screenshot index inside `gallery`.
    pub enlarged: Option<usize>,

    /// Prepared capability review screen (`Enter` on detail).
    pub deciding: Option<Preparation>,
    pub deciding_since: Option<Instant>,
    pub prepare_gen: u64,
    pub installing: bool,

    /// Active prepare/install/remove operation.
    pub working_on: Option<String>,
    pub progress_text: Option<String>,
    pub progress_fraction: Option<f32>,

    /// Actions drawer state.
    pub actions_open: bool,
    pub action_selected: usize,
    pub hovered_action: Option<usize>,
    pub hovered_row: Option<usize>,
    pub hovered_key: Option<SharedString>,
}

impl StoreState {
    pub fn new(updates: bool) -> Self {
        Self {
            scope: if updates {
                StoreScope::Updates
            } else {
                StoreScope::All
            },
            category: None,
            query: String::new(),
            windows_only: true,
            ready: true,
            loading: true,
            error: None,
            browse: None,
            selected: 0,
            scroll_top: 0.0,
            viewport: 336.0,
            browse_gen: 0,
            prefs_gen: 0,
            missed_refresh: false,
            opened: None,
            gallery: Vec::new(),
            gallery_gen: 0,
            enlarged: None,
            deciding: None,
            deciding_since: None,
            prepare_gen: 0,
            installing: false,
            working_on: None,
            progress_text: None,
            progress_fraction: None,
            actions_open: false,
            action_selected: 0,
            hovered_action: None,
            hovered_row: None,
            hovered_key: None,
        }
    }

    pub fn review_settled(&self, now: Instant) -> bool {
        self.deciding_since
            .map(|since| now.saturating_duration_since(since) >= REVIEW_SETTLE)
            .unwrap_or(true)
    }

    pub fn mark_review_settled_for_test(&mut self) {
        self.deciding_since = None;
    }

    pub fn rows(&self) -> &[StoreRow] {
        self.browse
            .as_ref()
            .map(|b| b.rows.as_slice())
            .unwrap_or(&[])
    }

    pub fn selected_row(&self) -> Option<&StoreRow> {
        self.rows().get(self.selected)
    }

    pub fn current_target_row(&self) -> Option<&StoreRow> {
        self.opened.as_ref().or_else(|| self.selected_row())
    }

    fn content_height(&self) -> f32 {
        if self.rows().is_empty() {
            LIST_PAD_Y * 2.0
        } else {
            LIST_PAD_Y * 2.0
                + self.rows().len() as f32 * ROW_HEIGHT
                + self.rows().len().saturating_sub(1) as f32 * ROW_GAP
        }
    }

    fn clamp_scroll(&mut self) {
        let max = (self.content_height() - self.viewport).max(0.0);
        self.scroll_top = self.scroll_top.clamp(0.0, max);
    }

    pub fn reveal_selected(&mut self) {
        let top = LIST_PAD_Y + self.selected as f32 * ROW_STRIDE;
        let bottom = top + ROW_HEIGHT;
        if top < self.scroll_top + LIST_PAD_Y {
            self.scroll_top = (top - LIST_PAD_Y).max(0.0);
        } else if bottom > self.scroll_top + self.viewport - LIST_PAD_Y {
            self.scroll_top = (bottom - self.viewport + LIST_PAD_Y).max(0.0);
        }
        self.clamp_scroll();
    }

    pub fn apply_progress(&mut self, progress: &Progress) {
        match progress {
            Progress::Fetching { done, total } => {
                self.progress_text = Some(format!("Fetching source ({done} / {total})..."));
                self.progress_fraction = (*total > 0).then(|| *done as f32 / *total as f32);
            }
            Progress::Dependencies { said } => {
                self.progress_text = Some(if said.trim().is_empty() {
                    "Installing npm packages...".to_string()
                } else {
                    format!("npm: {}", said.trim())
                });
                self.progress_fraction = None;
            }
            Progress::Building {
                command,
                done,
                total,
            } => {
                self.progress_text = Some(format!("Building {command} ({done} / {total})..."));
                self.progress_fraction = (*total > 0).then(|| *done as f32 / *total as f32);
            }
            Progress::Bundling { said } => {
                self.progress_text = Some(if said.trim().is_empty() {
                    "Bundling commands...".to_string()
                } else {
                    said.trim().to_string()
                });
                self.progress_fraction = None;
            }
        }
    }
}

fn synthetic_store_row(row: &StoreRow) -> LauncherRow {
    LauncherRow {
        id: format!("store:{}", row.name),
        mode: "store-listing".to_string(),
        target: row.name.clone(),
        title: row.title.clone(),
        address: Some(row.source_url.clone()),
        ..LauncherRow::default()
    }
}

fn format_installs(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        format!("{n}")
    }
}

fn short_rev(rev: &str) -> &str {
    if rev.len() > 7 && rev.is_ascii() {
        &rev[..7]
    } else {
        rev
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1_048_576 {
        format!("{:.1} MB", bytes as f64 / 1_048_576.0)
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn active_fill(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(210.0 / 360.0, 0.22, 0.56, 0.14)
    } else {
        colours.selected
    }
}

fn active_border(colours: &RowColours) -> Hsla {
    if colours.light {
        colours.accent.opacity(0.35)
    } else {
        colours.catch
    }
}

fn subtle_surface(colours: &RowColours) -> Hsla {
    if colours.light {
        hsla(0.0, 0.0, 1.0, 0.72)
    } else {
        hsla(0.0, 0.0, 1.0, 0.055)
    }
}

/// Accessible primary CTA colors across Spectral Dark, other dark themes, and Frost Light.
fn primary_cta_colors(colours: &RowColours) -> (Hsla, Hsla) {
    if colours.light {
        (colours.accent_bright, gpui_kit::rgb(0xFFFFFF).into())
    } else {
        (colours.card.primary, colours.card.primary_words)
    }
}

impl LauncherView {
    /// Opens the embedded Extension Store inside the launcher.
    pub(crate) fn open_store(
        &mut self,
        updates: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.mode = LauncherMode::Store(StoreState::new(updates));
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder("Search the extension store...", window, cx);
            field.focus(window, cx);
        });
        self.store_reload_prefs_and_browse(cx);
        self.settle(cx);
        cx.notify();
    }

    /// Re-reads `store.windows_only` and Node/esbuild readiness on PreferencesChanged,
    /// deferring browse refresh if the launcher is currently hidden.
    pub(crate) fn store_preferences_changed(&mut self, cx: &mut Context<Self>) {
        if !self.up {
            if let LauncherMode::Store(s) = &mut self.mode {
                s.missed_refresh = true;
            }
            return;
        }
        self.store_reload_prefs_and_browse(cx);
    }

    fn store_reload_prefs_and_browse(&mut self, cx: &mut Context<Self>) {
        let pgen = if let LauncherMode::Store(s) = &mut self.mode {
            s.prefs_gen += 1;
            s.prefs_gen
        } else {
            return;
        };
        let ready_ans = self.brain.store_ready();
        let win_only_ans = self.brain.store_windows_only();
        cx.spawn(async move |view, cx| {
            polled("load store readiness", async move {
                let ready = ready_ans.await.unwrap_or(true);
                let win_only = win_only_ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        if s.prefs_gen != pgen {
                            return;
                        }
                        s.ready = ready;
                        s.windows_only = win_only;
                    } else {
                        return;
                    }
                    view.store_browse_now(false, cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    pub(crate) fn store_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        if let LauncherMode::Store(s) = &mut self.mode {
            // Never mutate browse or close detail while Capability Review or Lightbox is active.
            if s.deciding.is_some() || s.enlarged.is_some() {
                return;
            }
            s.query = query;
            s.selected = 0;
            s.scroll_top = 0.0;
            s.actions_open = false;
            s.prepare_gen += 1;
            s.opened = None;
            s.enlarged = None;
        } else {
            return;
        }
        self.store_browse_now(false, cx);
    }

    pub(crate) fn store_browse_now(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let (query, gen) = if let LauncherMode::Store(s) = &mut self.mode {
            s.browse_gen += 1;
            s.loading = true;
            let q = Query {
                text: s.query.clone(),
                category: s.category.clone(),
                installed_only: s.scope == StoreScope::Installed,
                updates_only: s.scope == StoreScope::Updates,
                hide_blocked: s.windows_only,
            };
            (q, s.browse_gen)
        } else {
            return;
        };

        let ans = self.brain.store_browse(query, refresh);
        cx.spawn(async move |view, cx| {
            polled("browse extension store", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    let LauncherMode::Store(s) = &mut view.mode else {
                        return;
                    };
                    if s.browse_gen != gen {
                        return;
                    }
                    s.loading = false;
                    match res {
                        Ok(browse) => {
                            let opened_name = s.opened.as_ref().map(|r| r.name.clone());
                            s.error = None;
                            if let Some(name) = opened_name {
                                if let Some(updated) = browse.rows.iter().find(|r| r.name == name)
                                {
                                    s.opened = Some(updated.clone());
                                }
                            }
                            s.browse = Some(browse);
                            s.selected = s.selected.min(s.rows().len().saturating_sub(1));
                            s.reveal_selected();
                        }
                        Err(why) => {
                            s.error = Some(why);
                        }
                    }
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn store_open_detail(&mut self, row: StoreRow, cx: &mut Context<Self>) {
        let name = row.name.clone();
        self.status.clear();
        let gen = if let LauncherMode::Store(s) = &mut self.mode {
            s.opened = Some(row);
            s.gallery.clear();
            s.enlarged = None;
            s.actions_open = false;
            s.gallery_gen += 1;
            s.gallery_gen
        } else {
            return;
        };
        let ans = self.brain.store_gallery(name);
        cx.spawn(async move |view, cx| {
            polled("load store gallery", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        if s.gallery_gen == gen {
                            if let Ok(urls) = res {
                                s.gallery = urls;
                                cx.notify();
                            }
                        }
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_begin_prepare(&mut self, name: String, cx: &mut Context<Self>) {
        self.status.clear();
        let prep_gen = if let LauncherMode::Store(s) = &mut self.mode {
            if s.working_on.is_some() || !s.ready {
                return;
            }
            s.prepare_gen += 1;
            s.working_on = Some(name.clone());
            s.progress_text = Some("Inspecting source and capabilities...".to_string());
            s.progress_fraction = None;
            s.error = None;
            s.prepare_gen
        } else {
            return;
        };
        let ans = self.brain.store_prepare(name.clone());
        cx.spawn(async move |view, cx| {
            polled("store prepare", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    let still_same = matches!(
                        &view.mode,
                        LauncherMode::Store(s)
                            if view.up
                                && s.prepare_gen == prep_gen
                                && s.opened.as_ref().is_some_and(|r| r.name == name)
                    );
                    if !still_same {
                        // Release backend staging lock immediately if the user navigated away.
                        if res.is_ok() {
                            let discard = view.brain.store_discard();
                            cx.spawn(async move |_, _| {
                                polled("discard abandoned store prepare", async move {
                                    let _ = discard.await;
                                })
                                .await
                            })
                            .detach();
                        }
                        if let LauncherMode::Store(s) = &mut view.mode {
                            if s.working_on.as_deref() == Some(name.as_str()) && !s.installing {
                                s.working_on = None;
                                s.progress_text = None;
                                s.progress_fraction = None;
                            }
                        }
                        cx.notify();
                        return;
                    }
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.working_on = None;
                        s.progress_text = None;
                        s.progress_fraction = None;
                        match res {
                            Ok(prep) => {
                                let now = cx.background_executor().now();
                                s.deciding = Some(prep);
                                s.deciding_since = Some(now);
                                // Repaint once the 700 ms review settle window elapses.
                                let settle_gen = prep_gen;
                                cx.spawn(async move |view, cx| {
                                    polled("store review settle repaint", async move {
                                        cx.background_executor().timer(REVIEW_SETTLE).await;
                                        let _ = view.update(cx, |view, cx| {
                                            if matches!(
                                                &view.mode,
                                                LauncherMode::Store(s)
                                                    if s.prepare_gen == settle_gen && s.deciding.is_some()
                                            ) {
                                                cx.notify();
                                            }
                                        });
                                    })
                                    .await
                                })
                                .detach();
                            }
                            Err(why) => {
                                view.status = why;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_accept_install(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let name = if let LauncherMode::Store(s) = &mut self.mode {
            if s.working_on.is_some() || s.installing {
                return;
            }
            if !s.review_settled(now) {
                return;
            }
            let Some(prep) = s.deciding.as_ref() else {
                return;
            };
            let n = prep.name.clone();
            s.installing = true;
            s.working_on = Some(n.clone());
            s.progress_text = Some("Installing dependencies and building...".to_string());
            s.progress_fraction = None;
            n
        } else {
            return;
        };
        self.status.clear();

        let ans = self.brain.store_install(name.clone());
        cx.spawn(async move |view, cx| {
            polled("store install", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.installing = false;
                        s.working_on = None;
                        s.progress_text = None;
                        s.progress_fraction = None;
                        // Core releases staging whether install succeeds or fails; return from review.
                        s.deciding = None;
                        s.deciding_since = None;
                        match res {
                            Ok(done) => {
                                if let Some(opened) = s.opened.as_mut() {
                                    if opened.name == name {
                                        opened.installed = Some(flashrail_core::store::Installed {
                                            revision: done.revision.clone(),
                                            source: "store".to_string(),
                                            outdated: false,
                                        });
                                    }
                                }
                                let extra = if done.granted_beyond_listed.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " (also granted: {})",
                                        done.granted_beyond_listed.join(", ")
                                    )
                                };
                                view.status = format!(
                                    "Installed {} ({} commands){extra}",
                                    done.installed.title,
                                    done.installed.commands.len()
                                );
                                view.store_browse_now(false, cx);
                            }
                            Err(why) => {
                                view.status = why;
                            }
                        }
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn store_cancel_review(&mut self, cx: &mut Context<Self>) {
        if let LauncherMode::Store(s) = &mut self.mode {
            // Never discard staging while npm/esbuild is actively building inside it.
            if s.installing {
                self.status = "Wait for the build to finish before cancelling.".to_string();
                cx.notify();
                return;
            }
            s.prepare_gen += 1;
            s.deciding = None;
            s.deciding_since = None;
            s.working_on = None;
            s.progress_text = None;
            s.progress_fraction = None;
        } else {
            return;
        }
        let ans = self.brain.store_discard();
        cx.spawn(async move |_, _| {
            polled("store discard", async move {
                let _ = ans.await;
            })
            .await
        })
        .detach();
        cx.notify();
    }

    fn store_run_listing_action(&mut self, action_id: &'static str, cx: &mut Context<Self>) {
        let row = match &mut self.mode {
            LauncherMode::Store(s) => {
                if action_id == "flashrail.store.remove" && s.working_on.is_some() {
                    return;
                }
                s.actions_open = false;
                let target = s.current_target_row().cloned();
                if action_id == "flashrail.store.remove" {
                    if let Some(r) = &target {
                        s.working_on = Some(r.name.clone());
                    }
                }
                target
            }
            _ => None,
        };
        let Some(store_row) = row else {
            return;
        };
        if action_id == "flashrail.store.configure" {
            self.brain
                .open_settings(Some(format!("extensions:{}", store_row.name)));
            cx.notify();
            return;
        }
        let target_name = store_row.name.clone();
        let obj = synthetic_store_row(&store_row);
        let ans = self.brain.run_action(action_id.to_string(), obj);
        cx.spawn(async move |view, cx| {
            polled("store listing action", async move {
                let res = ans.await;
                let _ = view.update(cx, |view, cx| {
                    if let LauncherMode::Store(s) = &mut view.mode {
                        if action_id == "flashrail.store.remove"
                            && s.working_on.as_deref() == Some(target_name.as_str())
                        {
                            s.working_on = None;
                        }
                    }
                    match res {
                        Ok(outcome) => {
                            view.status = outcome.0;
                            if action_id == "flashrail.store.remove" {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    if let Some(opened) = s.opened.as_mut() {
                                        if opened.name == target_name {
                                            opened.installed = None;
                                        }
                                    }
                                }
                                view.store_browse_now(false, cx);
                            }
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

    pub(crate) fn store_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        let is_actions_chord = self.keys.navigation.get(&input.chord) == Some(&Move::Actions)
            || (input.ctrl
                && !input.alt
                && !input.shift
                && !input.meta
                && matches!(input.key.as_str(), "k" | "K"));

        // 1. Lightbox captures all keys (Escape closes, Left/Right steps through gallery).
        if matches!(&self.mode, LauncherMode::Store(s) if s.enlarged.is_some()) {
            match input.key.as_str() {
                "Escape" => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.enlarged = None;
                    }
                    cx.notify();
                }
                "ArrowRight" | "Right" if plain => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        if let Some(idx) = s.enlarged {
                            if !s.gallery.is_empty() {
                                s.enlarged = Some((idx + 1) % s.gallery.len());
                            }
                        }
                    }
                    cx.notify();
                }
                "ArrowLeft" | "Left" if plain => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        if let Some(idx) = s.enlarged {
                            if !s.gallery.is_empty() {
                                s.enlarged = Some((idx + s.gallery.len() - 1) % s.gallery.len());
                            }
                        }
                    }
                    cx.notify();
                }
                _ => {}
            }
            return true;
        }

        // 2. Capability review captures all keys so stray typing never edits the background search bar.
        if matches!(&self.mode, LauncherMode::Store(s) if s.deciding.is_some()) {
            match input.key.as_str() {
                "Escape" => {
                    self.store_cancel_review(cx);
                }
                "Enter" if plain => {
                    self.store_accept_install(cx);
                }
                _ => {}
            }
            return true;
        }

        // 3. Actions drawer captures all keys while open.
        if let LauncherMode::Store(s) = &self.mode {
            if s.actions_open {
                let has_installed = s
                    .current_target_row()
                    .is_some_and(|r| r.installed.is_some());
                let count = if has_installed { 3 } else { 1 };
                if input.key == "Escape" || is_actions_chord {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.actions_open = false;
                    }
                    cx.notify();
                    return true;
                }
                if input.ctrl && !input.alt && !input.meta {
                    if !input.shift && input.key == "," && has_installed {
                        self.store_run_listing_action("flashrail.store.configure", cx);
                        return true;
                    }
                    if input.shift && input.key.eq_ignore_ascii_case("x") && has_installed {
                        self.store_run_listing_action("flashrail.store.remove", cx);
                        return true;
                    }
                }
                match input.key.as_str() {
                    "Down" | "ArrowDown" => {
                        if let LauncherMode::Store(s) = &mut self.mode {
                            s.action_selected = (s.action_selected + 1) % count;
                        }
                        cx.notify();
                        return true;
                    }
                    "Up" | "ArrowUp" => {
                        if let LauncherMode::Store(s) = &mut self.mode {
                            s.action_selected = if s.action_selected == 0 {
                                count - 1
                            } else {
                                s.action_selected - 1
                            };
                        }
                        cx.notify();
                        return true;
                    }
                    "Enter" => {
                        let idx = match &self.mode {
                            LauncherMode::Store(s) => s.action_selected,
                            _ => 0,
                        };
                        let action_id = if idx == 0 {
                            "flashrail.store.copySource"
                        } else if idx == 1 && has_installed {
                            "flashrail.store.configure"
                        } else {
                            "flashrail.store.remove"
                        };
                        self.store_run_listing_action(action_id, cx);
                        return true;
                    }
                    _ => return true,
                }
            }
        }

        // 4. Global Store chords.
        if is_actions_chord {
            if let LauncherMode::Store(s) = &mut self.mode {
                if s.current_target_row().is_some() {
                    s.actions_open = !s.actions_open;
                    s.action_selected = 0;
                }
            }
            cx.notify();
            return true;
        }
        if input.ctrl && !input.alt && !input.meta {
            match input.key.as_str() {
                "t" | "T" => {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.scope = if input.shift {
                            s.scope.prev()
                        } else {
                            s.scope.next()
                        };
                        s.prepare_gen += 1;
                        s.opened = None;
                        s.selected = 0;
                        s.scroll_top = 0.0;
                    }
                    self.store_browse_now(false, cx);
                    return true;
                }
                "r" | "R" if !input.shift => {
                    self.store_browse_now(true, cx);
                    return true;
                }
                "," if !input.shift => {
                    let is_installed = matches!(
                        &self.mode,
                        LauncherMode::Store(s)
                            if s.current_target_row().is_some_and(|r| r.installed.is_some())
                    );
                    if is_installed {
                        self.store_run_listing_action("flashrail.store.configure", cx);
                        return true;
                    }
                }
                "x" | "X" if input.shift => {
                    let is_installed = matches!(
                        &self.mode,
                        LauncherMode::Store(s)
                            if s.current_target_row().is_some_and(|r| r.installed.is_some())
                    );
                    if is_installed {
                        self.store_run_listing_action("flashrail.store.remove", cx);
                    }
                    return true;
                }
                _ => {}
            }
        }

        // 5. Detail or Browse List navigation.
        let in_detail = matches!(&self.mode, LauncherMode::Store(s) if s.opened.is_some());
        match input.key.as_str() {
            "Escape" => {
                if in_detail {
                    if let LauncherMode::Store(s) = &mut self.mode {
                        s.prepare_gen += 1;
                        s.opened = None;
                        s.enlarged = None;
                        s.actions_open = false;
                    }
                    cx.notify();
                } else if !self.query(cx).is_empty() {
                    self.field.update(cx, |f, cx| f.set_value("", window, cx));
                    self.store_query_changed(cx);
                } else {
                    self.exit_subview_to_root(window, cx);
                }
                true
            }
            "Enter" if plain => {
                if in_detail {
                    let (target, ready) = match &self.mode {
                        LauncherMode::Store(s) => (s.opened.clone(), s.ready),
                        _ => (None, false),
                    };
                    if let Some(row) = target {
                        let actionable = ready
                            && !row.native
                            && row.blocked.is_none()
                            && (row.installed.is_none()
                                || row.installed.as_ref().is_some_and(|i| i.outdated));
                        if actionable {
                            self.store_begin_prepare(row.name, cx);
                        } else if row.installed.is_some() {
                            self.store_run_listing_action("flashrail.store.configure", cx);
                        }
                    }
                } else {
                    let chosen = match &self.mode {
                        LauncherMode::Store(s) => s.selected_row().cloned(),
                        _ => None,
                    };
                    if let Some(row) = chosen {
                        self.store_open_detail(row, cx);
                    }
                }
                true
            }
            "Down" | "ArrowDown" if !in_detail => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    let len = s.rows().len();
                    if len > 0 {
                        s.selected = (s.selected + 1).min(len - 1);
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "Up" | "ArrowUp" if !in_detail => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    s.selected = s.selected.saturating_sub(1);
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            "PageDown" if !in_detail => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    let len = s.rows().len();
                    if len > 0 {
                        s.selected = (s.selected + 6).min(len - 1);
                        s.reveal_selected();
                    }
                }
                cx.notify();
                true
            }
            "PageUp" if !in_detail => {
                if let LauncherMode::Store(s) = &mut self.mode {
                    s.selected = s.selected.saturating_sub(6);
                    s.reveal_selected();
                }
                cx.notify();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn render_store_header_right(
        &self,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (scope, updates_count, hovered_key, hide_scopes) = match &self.mode {
            LauncherMode::Store(s) => (
                s.scope,
                s.browse.as_ref().map(|b| b.updates).unwrap_or(0),
                s.hovered_key.clone(),
                s.deciding.is_some() || s.enlarged.is_some(),
            ),
            _ => return div().into_any_element(),
        };
        if hide_scopes {
            return div().into_any_element();
        }

        let scopes = [StoreScope::All, StoreScope::Installed, StoreScope::Updates];
        let pills: Vec<AnyElement> = scopes
            .into_iter()
            .map(|sc| {
                let active = sc == scope;
                let key = SharedString::from(format!("store-scope-{}", sc.label()));
                let hov = hovered_key.as_ref() == Some(&key);
                let label = if sc == StoreScope::Updates && updates_count > 0 {
                    format!("Updates ({updates_count})")
                } else {
                    sc.label().to_string()
                };
                div()
                    .id(key.clone())
                    .h(px(24.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        active_fill(&colours)
                    } else if hov {
                        colours.hover
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .border_1()
                    .border_color(if active {
                        active_border(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { colours.text } else { colours.meta })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store scope", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_key = Some(key.clone());
                                } else if s.hovered_key.as_ref() == Some(&key) {
                                    s.hovered_key = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("click store scope", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.scope = sc;
                                s.prepare_gen += 1;
                                s.opened = None;
                                s.selected = 0;
                                s.scroll_top = 0.0;
                            }
                            view.store_browse_now(false, cx);
                        })
                    }))
                    .child(label)
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(subtle_surface(&colours))
            .border_1()
            .border_color(colours.hairline)
            .children(pills)
            .into_any_element()
    }

    fn build_store_actions_drawer(
        &self,
        has_installed: bool,
        action_selected: usize,
        hovered_action: Option<usize>,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut entries: Vec<(&'static str, &'static str, &'static [&'static str], bool)> = vec![(
            "flashrail.store.copySource",
            "Copy Source Link",
            &[],
            false,
        )];
        if has_installed {
            entries.push((
                "flashrail.store.configure",
                "Configure Extension",
                &["Ctrl", ","],
                false,
            ));
            entries.push((
                "flashrail.store.remove",
                "Remove Extension",
                &["Ctrl", "Shift", "X"],
                true,
            ));
        }
        let items: Vec<AnyElement> = entries
            .into_iter()
            .enumerate()
            .map(|(idx, (id, label, keys, danger))| {
                let is_sel = idx == action_selected;
                let is_hov = hovered_action == Some(idx);
                let bg = if is_sel {
                    if danger {
                        colours.danger.opacity(if colours.light { 0.14 } else { 0.20 })
                    } else {
                        active_fill(&colours)
                    }
                } else if is_hov {
                    colours.hover
                } else {
                    gpui_kit::transparent_black()
                };
                div()
                    .id(("store-action", idx))
                    .h(px(30.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(bg)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if danger {
                        colours.danger_text
                    } else {
                        colours.text
                    })
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store action", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_action = Some(idx);
                                    s.action_selected = idx;
                                } else if s.hovered_action == Some(idx) {
                                    s.hovered_action = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("click store action", || {
                            view.store_run_listing_action(id, cx);
                        })
                    }))
                    .child(label)
                    .when(!keys.is_empty(), |r| {
                        r.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.5))
                                .children(keys.iter().map(|k| {
                                    div()
                                        .h(px(17.0))
                                        .min_w(px(17.0))
                                        .px(px(4.0))
                                        .rounded(px(4.0))
                                        .bg(colours.chip)
                                        .border_1()
                                        .border_color(colours.hairline)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.0))
                                        .text_color(colours.meta)
                                        .child(*k)
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        div()
            .id("store-actions-backdrop")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, _: &MouseDownEvent, _, cx| {
                    guard("close store actions", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            s.actions_open = false;
                        }
                        cx.notify();
                    })
                }),
            )
            .child(
                div()
                    .id("store-actions-drawer")
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(10.0))
                    .w(px(248.0))
                    .p(px(6.0))
                    .rounded(px(10.0))
                    .bg(colours.menu_fill)
                    .border_1()
                    .border_color(colours.menu_edge)
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &MouseDownEvent, _, cx| {
                            guard("absorb store drawer", || cx.stop_propagation())
                        }),
                    )
                    .children(items),
            )
            .into_any_element()
    }

    pub(crate) fn render_store(
        &mut self,
        viewport: f32,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let now = cx.background_executor().now();
        let (
            ready,
            loading,
            error,
            browse,
            category,
            selected,
            scroll_top,
            content_h,
            list_vp,
            opened,
            gallery,
            enlarged,
            deciding,
            review_settled,
            installing,
            working_on,
            progress_text,
            progress_fraction,
            actions_open,
            action_selected,
            hovered_action,
            hovered_row,
            hovered_key,
        ) = {
            let LauncherMode::Store(s) = &mut self.mode else {
                return div().into_any_element();
            };
            let overhead = 32.0 + if s.ready { 0.0 } else { 32.0 };
            let vp = (viewport - overhead).max(120.0);
            s.viewport = vp;
            s.clamp_scroll();
            (
                s.ready,
                s.loading,
                s.error.clone(),
                s.browse.clone(),
                s.category.clone(),
                s.selected,
                s.scroll_top,
                s.content_height(),
                vp,
                s.opened.clone(),
                s.gallery.clone(),
                s.enlarged,
                s.deciding.clone(),
                s.review_settled(now),
                s.installing,
                s.working_on.clone(),
                s.progress_text.clone(),
                s.progress_fraction,
                s.actions_open,
                s.action_selected,
                s.hovered_action,
                s.hovered_row,
                s.hovered_key.clone(),
            )
        };

        // Screen 3: Capability Review (`deciding`).
        if let Some(prep) = deciding {
            return self.render_store_review(
                prep,
                review_settled,
                installing,
                working_on,
                progress_text,
                progress_fraction,
                colours,
                cx,
            );
        }

        // Screen 2: Extension Detail (`opened`).
        if let Some(row) = opened {
            return self.render_store_detail(
                row,
                ready,
                gallery,
                enlarged,
                working_on,
                progress_text,
                progress_fraction,
                actions_open,
                action_selected,
                hovered_action,
                colours,
                cx,
            );
        }

        // Screen 1: Browse List.
        let categories = browse
            .as_ref()
            .map(|b| b.categories.clone())
            .unwrap_or_default();
        let rows = browse.as_ref().map(|b| b.rows.clone()).unwrap_or_default();

        let mut cat_pills: Vec<AnyElement> = Vec::new();
        let all_active = category.is_none();
        cat_pills.push(
            div()
                .id("store-cat-all")
                .flex_none()
                .h(px(22.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(if all_active {
                    active_fill(&colours)
                } else {
                    gpui_kit::transparent_black()
                })
                .border_1()
                .border_color(if all_active {
                    active_border(&colours)
                } else {
                    gpui_kit::transparent_black()
                })
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(11.0))
                .font_weight(if all_active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if all_active { colours.text } else { colours.meta })
                .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                    guard("store cat all", || {
                        if let LauncherMode::Store(s) = &mut view.mode {
                            s.category = None;
                            s.selected = 0;
                            s.scroll_top = 0.0;
                        }
                        view.store_browse_now(false, cx);
                    })
                }))
                .child("Any category")
                .into_any_element(),
        );

        for (i, cat) in categories.iter().take(7).enumerate() {
            let active = category.as_deref() == Some(cat.name.as_str());
            let name = cat.name.clone();
            cat_pills.push(
                div()
                    .id(("store-cat", i))
                    .flex_none()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(if active {
                        active_fill(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .border_1()
                    .border_color(if active {
                        active_border(&colours)
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active { colours.text } else { colours.meta })
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        guard("store cat select", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                s.category = Some(name.clone());
                                s.selected = 0;
                                s.scroll_top = 0.0;
                            }
                            view.store_browse_now(false, cx);
                        })
                    }))
                    .child(cat.name.clone())
                    .into_any_element(),
            );
        }

        let cat_bar = div()
            .h(px(32.0))
            .w_full()
            .flex_none()
            .px(px(16.0))
            .border_b_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .gap(px(4.0))
            .overflow_hidden()
            .children(cat_pills);

        // Virtualize visible rows so browsing 1,000+ extensions stays O(1) per frame.
        let first_idx = ((scroll_top - LIST_PAD_Y).max(0.0) / ROW_STRIDE).floor() as usize;
        let visible_count = (list_vp / ROW_STRIDE).ceil() as usize + 3;
        let last_idx = (first_idx + visible_count).min(rows.len());
        let top_spacer = first_idx as f32 * ROW_STRIDE;

        let mut row_els: Vec<AnyElement> = Vec::with_capacity(last_idx.saturating_sub(first_idx));
        for idx in first_idx..last_idx {
            let row = &rows[idx];
            let is_sel = idx == selected;
            let is_hov = hovered_row == Some(idx);
            let is_working = working_on.as_deref() == Some(row.name.as_str());
            let bg = if is_sel {
                active_fill(&colours)
            } else if is_hov {
                colours.hover
            } else {
                gpui_kit::transparent_black()
            };
            let border = if is_sel {
                active_border(&colours)
            } else {
                gpui_kit::transparent_black()
            };
            let monogram = row
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "E".to_string());

            let status_pill: Option<AnyElement> = if row.blocked.is_some() {
                Some(
                    div()
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(colours.danger.opacity(if colours.light { 0.12 } else { 0.18 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if colours.light {
                            gpui_kit::rgb(0x991B1B).into()
                        } else {
                            colours.danger_text
                        })
                        .child("macOS only")
                        .into_any_element(),
                )
            } else if let Some(inst) = &row.installed {
                if inst.outdated {
                    let (upd_bg, upd_fg) = primary_cta_colors(&colours);
                    Some(
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(upd_bg)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(upd_fg)
                            .child("Update")
                            .into_any_element(),
                    )
                } else {
                    Some(
                        div()
                            .h(px(20.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("Installed")
                            .into_any_element(),
                    )
                }
            } else if row.native {
                Some(
                    div()
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(5.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .items_center()
                        .text_size(px(10.5))
                        .text_color(colours.meta)
                        .child("Built here")
                        .into_any_element(),
                )
            } else {
                None
            };

            let meta_line = match (!row.author_name.is_empty(), !row.native && row.downloads > 0) {
                (true, true) => format!("by {} · {}", row.author_name, format_installs(row.downloads)),
                (true, false) => format!("by {}", row.author_name),
                (false, true) => format_installs(row.downloads),
                (false, false) => String::new(),
            };

            let row_for_click = row.clone();
            row_els.push(
                div()
                    .id(("store-row", idx))
                    .h(px(ROW_HEIGHT))
                    .w_full()
                    .px(px(8.0))
                    .rounded(px(8.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                        guard("hover store row", || {
                            if let LauncherMode::Store(s) = &mut view.mode {
                                if *over {
                                    s.hovered_row = Some(idx);
                                } else if s.hovered_row == Some(idx) {
                                    s.hovered_row = None;
                                }
                                cx.notify();
                            }
                        })
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                            guard("click store row", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.selected = idx;
                                }
                                if event.click_count >= 2 {
                                    view.store_open_detail(row_for_click.clone(), cx);
                                } else {
                                    cx.notify();
                                }
                            })
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .size(px(32.0))
                                    .rounded(px(8.0))
                                    .flex_none()
                                    .bg(subtle_surface(&colours))
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(monogram),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(px(13.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(colours.text)
                                                    .truncate()
                                                    .child(row.title.clone()),
                                            )
                                            .when(!meta_line.is_empty(), |r| {
                                                r.child(
                                                    div()
                                                        .flex_none()
                                                        .text_size(px(11.0))
                                                        .text_color(colours.meta)
                                                        .child(meta_line),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(if is_working {
                                                colours.info
                                            } else {
                                                colours.meta
                                            })
                                            .truncate()
                                            .child(if is_working {
                                                progress_text
                                                    .clone()
                                                    .unwrap_or_else(|| "Working...".to_string())
                                            } else {
                                                row.description.clone()
                                            }),
                                    ),
                            ),
                    )
                    .children(status_pill)
                    .into_any_element(),
            );
        }

        let empty_msg = if let Some(err) = error {
            err
        } else if loading {
            "Reading the extension store...".to_string()
        } else {
            "No matching extensions found.".to_string()
        };

        let drawer = actions_open.then(|| {
            let has_installed = rows
                .get(selected)
                .is_some_and(|r| r.installed.is_some());
            self.build_store_actions_drawer(
                has_installed,
                action_selected,
                hovered_action,
                colours,
                cx,
            )
        });

        let summary_text = if !self.status.is_empty() {
            self.status.clone()
        } else if let Some(b) = &browse {
            if b.hidden > 0 {
                format!("{} of {} extensions · {} hidden", b.matched, b.total, b.hidden)
            } else {
                format!("{} of {} extensions", b.matched, b.total)
            }
        } else {
            "Extension Store".to_string()
        };

        let _ = hovered_key;
        let scrollbar = (content_h > list_vp + 1.0).then(|| {
            let track_h = (list_vp - 12.0).max(20.0);
            let thumb_h = ((list_vp / content_h) * track_h).clamp(24.0, track_h);
            let max_scroll = (content_h - list_vp).max(1.0);
            let thumb_y = 6.0 + (scroll_top / max_scroll) * (track_h - thumb_h);
            div()
                .absolute()
                .right(px(3.0))
                .top(px(thumb_y))
                .w(px(3.5))
                .h(px(thumb_h))
                .rounded(px(2.0))
                .bg(colours.thumb)
        });

        let body = div()
            .id("store-list-viewport")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                guard("scroll store list", || {
                    let delta = f32::from(event.delta.pixel_delta(px(40.0)).y);
                    if let LauncherMode::Store(s) = &mut view.mode {
                        s.scroll_top -= delta;
                        s.clamp_scroll();
                    }
                    cx.notify();
                })
            }))
            .child(if rows.is_empty() {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(24.0))
                    .text_size(px(13.0))
                    .text_color(colours.meta)
                    .child(empty_msg)
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .px(px(LIST_PAD_X))
                    .pt(px(LIST_PAD_Y + top_spacer))
                    .pb(px(LIST_PAD_Y))
                    .mt(px(-scroll_top))
                    .flex()
                    .flex_col()
                    .gap(px(ROW_GAP))
                    .children(row_els)
                    .into_any_element()
            })
            .children(scrollbar)
            .children(drawer);

        let actions_caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let chin = div()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(16.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(11.5))
                    .text_color(colours.meta)
                    .truncate()
                    .child(summary_text),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .flex_none()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child("Open"),
                            )
                            .children(chord_caps(&["Enter".to_string()], colours, false)),
                    )
                    .child(
                        div()
                            .id("store-actions-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("click store actions btn", || {
                                    if let LauncherMode::Store(s) = &mut view.mode {
                                        if s.current_target_row().is_some() {
                                            s.actions_open = !s.actions_open;
                                            s.action_selected = 0;
                                        }
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Actions"),
                            )
                            .children(chord_caps(&actions_caps, colours, false)),
                    ),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .when(!ready, |col| {
                col.child(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(7.0))
                        .bg(colours.info_fill)
                        .border_b_1()
                        .border_color(colours.info_rim)
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child("Node.js is required to build and install extensions from the Store."),
                )
            })
            .child(cat_bar)
            .child(body)
            .child(chin)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_store_detail(
        &self,
        row: StoreRow,
        ready: bool,
        gallery: Vec<String>,
        enlarged: Option<usize>,
        working_on: Option<String>,
        progress_text: Option<String>,
        progress_fraction: Option<f32>,
        actions_open: bool,
        action_selected: usize,
        hovered_action: Option<usize>,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_installed = row.installed.is_some();
        let is_outdated = row.installed.as_ref().is_some_and(|i| i.outdated);
        let actionable =
            ready && !row.native && row.blocked.is_none() && (!is_installed || is_outdated);
        let busy = working_on.is_some();
        let (cta_bg, cta_fg) = primary_cta_colors(&colours);
        let cta_label = if is_outdated {
            "Update"
        } else if is_installed {
            "Installed"
        } else {
            "Install"
        };
        let row_name = row.name.clone();
        let monogram = row
            .title
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "E".to_string());

        let command_els: Vec<AnyElement> = row
            .commands
            .iter()
            .map(|cmd| {
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(7.0))
                    .bg(subtle_surface(&colours))
                    .border_1()
                    .border_color(colours.hairline)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(colours.text)
                                    .child(cmd.title.clone()),
                            )
                            .when(!cmd.description.is_empty(), |c| {
                                c.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(colours.meta)
                                        .truncate()
                                        .child(cmd.description.clone()),
                                )
                            }),
                    )
                    .when(!cmd.runnable, |r| {
                        r.child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(colours.danger.opacity(0.12))
                                .text_size(px(10.0))
                                .text_color(if colours.light {
                                    gpui_kit::rgb(0x991B1B).into()
                                } else {
                                    colours.danger_text
                                })
                                .child(cmd.mode.clone()),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        let lightbox = enlarged.and_then(|idx| {
            gallery.get(idx).map(|url| {
                let total = gallery.len();
                div()
                    .id("store-lightbox")
                    .absolute()
                    .inset_0()
                    .bg(hsla(0.0, 0.0, 0.0, 0.72))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|view, _: &MouseDownEvent, _, cx| {
                            guard("close store lightbox", || {
                                if let LauncherMode::Store(s) = &mut view.mode {
                                    s.enlarged = None;
                                }
                                cx.notify();
                            })
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(520.0))
                            .p(px(16.0))
                            .rounded(px(10.0))
                            .bg(colours.menu_fill)
                            .border_1()
                            .border_color(colours.menu_edge)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(format!("Screenshot {} of {total}", idx + 1)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.meta)
                                    .child(url.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(gpui_kit::rgb(0xFFFFFF))
                            .child(if total > 1 {
                                "Left / Right switches · Click or Esc to close"
                            } else {
                                "Click or press Esc to close"
                            }),
                    )
            })
        });

        let detail_drawer = actions_open.then(|| {
            self.build_store_actions_drawer(
                is_installed,
                action_selected,
                hovered_action,
                colours,
                cx,
            )
        });

        let body_scroll = div()
            .id("store-detail-body")
            .size_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .when(!ready, |col| {
                col.child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.info)
                                .child("Node.js is required before installing extensions."),
                        )
                        .child(
                            div()
                                .id("store-detail-node-settings")
                                .px(px(8.0))
                                .py(px(4.0))
                                .rounded(px(5.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.text)
                                .on_click(cx.listener(|view, _: &ClickEvent, _, _| {
                                    guard("open extensions settings", || {
                                        view.brain.open_settings(Some("extensions".to_string()));
                                    })
                                }))
                                .child("Extensions Settings"),
                        ),
                )
            })
            .when_some(row.blocked.clone(), |col, why| {
                col.child(
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.16 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .text_size(px(11.5))
                        .text_color(if colours.light {
                            gpui_kit::rgb(0x991B1B).into()
                        } else {
                            colours.danger_text
                        })
                        .child(why),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .child(
                                div()
                                    .size(px(40.0))
                                    .rounded(px(10.0))
                                    .bg(subtle_surface(&colours))
                                    .border_1()
                                    .border_color(colours.hairline)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(16.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(colours.text)
                                    .child(monogram),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(15.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(colours.text)
                                            .child(row.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(colours.meta)
                                            .child(format!(
                                                "by {} · rev {}",
                                                if row.author_name.is_empty() {
                                                    row.author.as_str()
                                                } else {
                                                    row.author_name.as_str()
                                                },
                                                short_rev(&row.revision)
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(is_installed, |row_cta| {
                                let cfg_name = row.name.clone();
                                row_cta.child(
                                    div()
                                        .id("store-detail-configure")
                                        .h(px(30.0))
                                        .px(px(12.0))
                                        .rounded(px(7.0))
                                        .bg(subtle_surface(&colours))
                                        .border_1()
                                        .border_color(colours.hairline)
                                        .flex()
                                        .items_center()
                                        .cursor_pointer()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                            guard("configure store extension", || {
                                                view.brain.open_settings(Some(format!(
                                                    "extensions:{cfg_name}"
                                                )));
                                                cx.notify();
                                            })
                                        }))
                                        .child("Configure"),
                                )
                            })
                            .when(actionable, |hdr| {
                                hdr.child(
                                    div()
                                        .id("store-detail-cta")
                                        .h(px(30.0))
                                        .px(px(14.0))
                                        .rounded(px(7.0))
                                        .bg(if busy {
                                            subtle_surface(&colours)
                                        } else {
                                            cta_bg
                                        })
                                        .flex()
                                        .items_center()
                                        .when(!busy, |el| el.cursor_pointer())
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if busy { colours.meta } else { cta_fg })
                                        .when(!busy, |el| {
                                            el.on_click(cx.listener(
                                                move |view, _: &ClickEvent, _, cx| {
                                                    guard("click store install", || {
                                                        view.store_begin_prepare(
                                                            row_name.clone(),
                                                            cx,
                                                        );
                                                    })
                                                },
                                            ))
                                        })
                                        .child(if busy { "Preparing..." } else { cta_label }),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(19.5))
                    .text_color(colours.text)
                    .child(row.description.clone()),
            )
            .when(!gallery.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .flex_wrap()
                        .children(gallery.iter().enumerate().map(|(idx, _)| {
                            div()
                                .id(("store-shot", idx))
                                .h(px(26.0))
                                .px(px(10.0))
                                .rounded(px(6.0))
                                .bg(subtle_surface(&colours))
                                .border_1()
                                .border_color(colours.hairline)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .text_size(px(11.0))
                                .text_color(colours.meta)
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    guard("open store shot", || {
                                        if let LauncherMode::Store(s) = &mut view.mode {
                                            s.enlarged = Some(idx);
                                        }
                                        cx.notify();
                                    })
                                }))
                                .child(format!("Screenshot {}", idx + 1))
                        })),
                )
            })
            .when(!command_els.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(colours.meta)
                                .child(format!("Commands ({})", command_els.len())),
                        )
                        .children(command_els),
                )
            });

        // Overlay lightbox & actions drawer as siblings outside scroll container so scrolling never clips them.
        let body = div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .child(body_scroll)
            .children(detail_drawer)
            .children(lightbox);

        let left_footer = if let Some(msg) = progress_text {
            let pct = progress_fraction.unwrap_or(0.35).clamp(0.05, 1.0);
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(70.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(subtle_surface(&colours))
                        .overflow_hidden()
                        .child(div().w(px(70.0 * pct)).h_full().bg(colours.info)),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child(msg),
                )
                .into_any_element()
        } else if !self.status.is_empty() {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(colours.text)
                .truncate()
                .child(self.status.clone())
                .into_any_element()
        } else if is_installed {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Ctrl+Shift+X removes this extension")
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child(if row.native {
                    "Built into Flashrail".to_string()
                } else {
                    format!("{} installs", format_installs(row.downloads))
                })
                .into_any_element()
        };

        let actions_caps = footer::keycaps(&footer::actions_chord(&self.keys.navigation));
        let chin = div()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(16.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(left_footer)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .when(actionable || is_installed, |r| {
                        let enter_label = if actionable { cta_label } else { "Configure" };
                        r.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child(enter_label),
                                )
                                .children(chord_caps(&["Enter".to_string()], colours, false)),
                        )
                    })
                    .child(
                        div()
                            .id("store-detail-actions-btn")
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                guard("click detail actions", || {
                                    if let LauncherMode::Store(s) = &mut view.mode {
                                        s.actions_open = !s.actions_open;
                                        s.action_selected = 0;
                                    }
                                    cx.notify();
                                })
                            }))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Actions"),
                            )
                            .children(chord_caps(&actions_caps, colours, false)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(colours.meta)
                                    .child("Back"),
                            )
                            .children(chord_caps(&["Esc".to_string()], colours, false)),
                    ),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(chin)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_store_review(
        &self,
        prep: Preparation,
        settled: bool,
        installing: bool,
        working_on: Option<String>,
        progress_text: Option<String>,
        progress_fraction: Option<f32>,
        colours: RowColours,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = installing || working_on.is_some();
        let can_install = !busy && settled;
        let (cta_bg, cta_fg) = primary_cta_colors(&colours);
        let danger_ink: Hsla = if colours.light {
            gpui_kit::rgb(0x991B1B).into()
        } else {
            colours.danger_text
        };

        let cap_els: Vec<AnyElement> = if prep.capabilities.is_empty() {
            vec![div()
                .text_size(px(12.0))
                .text_color(colours.meta)
                .child("Nothing in its own source reaches outside itself.")
                .into_any_element()]
        } else {
            prep.capabilities
                .iter()
                .map(|cap| {
                    div()
                        .w_full()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(colours.text)
                                        .child(cap.title.clone()),
                                )
                                .when(!cap.mediated, |r| {
                                    r.child(
                                        div()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(4.0))
                                            .bg(colours.danger.opacity(if colours.light {
                                                0.12
                                            } else {
                                                0.16
                                            }))
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(danger_ink)
                                            .child("Flashrail never sees this"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(colours.meta)
                                .child(cap.detail.clone()),
                        )
                        .into_any_element()
                })
                .collect()
        };

        let has_build_meta = !prep.packages.is_empty() || !prep.secrets.is_empty();
        let pkg_summary = if prep.packages.len() <= 8 {
            prep.packages.join(", ")
        } else {
            format!(
                "{}, +{} more",
                prep.packages[..8].join(", "),
                prep.packages.len() - 8
            )
        };

        let body = div()
            .id("store-review-body")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(15.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colours.text)
                            .child(format!("Review {}", prep.title)),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(colours.meta)
                            .child(format!(
                                "{} files · {} · rev {}",
                                prep.files,
                                format_bytes(prep.bytes),
                                short_rev(&prep.revision)
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(colours.meta)
                            .child("What this code appears to be able to do"),
                    )
                    .children(cap_els),
            )
            .when(!prep.refused.is_empty(), |col| {
                col.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.15 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(danger_ink)
                                .child("Commands skipped on Windows"),
                        )
                        .children(prep.refused.iter().map(|line| {
                            div()
                                .text_size(px(11.5))
                                .text_color(danger_ink)
                                .child(line.clone())
                        })),
                )
            })
            .when(has_build_meta, |col| {
                col.child(
                    div()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(subtle_surface(&colours))
                        .border_1()
                        .border_color(colours.hairline)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(!prep.packages.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.text)
                                    .child(format!(
                                        "npm packages ({}): {pkg_summary}",
                                        prep.packages.len()
                                    )),
                            )
                        })
                        .when(!prep.secrets.is_empty(), |box_el| {
                            box_el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(colours.text)
                                    .child(format!("Credentials requested: {}", prep.secrets.join(", "))),
                            )
                        }),
                )
            })
            .when_some(prep.api_warning.clone(), |col, warn| {
                col.child(
                    div()
                        .p(px(9.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .child(warn),
                )
            })
            .when(!prep.mac_only.is_empty(), |col| {
                let markers = prep
                    .mac_only
                    .iter()
                    .take(4)
                    .map(|m| {
                        if m.seen_in.is_empty() {
                            m.marker.clone()
                        } else {
                            format!("{} ({})", m.marker, m.seen_in[0])
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                col.child(
                    div()
                        .p(px(9.0))
                        .rounded(px(7.0))
                        .bg(colours.danger.opacity(if colours.light { 0.10 } else { 0.14 }))
                        .border_1()
                        .border_color(colours.danger.opacity(0.32))
                        .text_size(px(11.5))
                        .text_color(danger_ink)
                        .child(format!("macOS-specific references found: {markers}")),
                )
            })
            .when(!prep.not_enforced.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(colours.info_fill)
                        .border_1()
                        .border_color(colours.info_rim)
                        .text_size(px(11.0))
                        .text_color(colours.info)
                        .child(prep.not_enforced),
                )
            });

        let left_status = if let Some(msg) = progress_text {
            let pct = progress_fraction.unwrap_or(0.4).clamp(0.05, 1.0);
            let label = if !self.status.is_empty() {
                format!("{msg} · {}", self.status)
            } else {
                msg
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_none()
                        .w(px(72.0))
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(subtle_surface(&colours))
                        .overflow_hidden()
                        .child(div().w(px(72.0 * pct)).h_full().bg(colours.info)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .text_color(colours.info)
                        .truncate()
                        .child(label),
                )
                .into_any_element()
        } else if !self.status.is_empty() {
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(11.5))
                .text_color(danger_ink)
                .truncate()
                .child(self.status.clone())
                .into_any_element()
        } else {
            div()
                .text_size(px(11.5))
                .text_color(colours.meta)
                .child("Review capabilities before installing")
                .into_any_element()
        };

        let chin = div()
            .h(px(CHIN_HEIGHT))
            .w_full()
            .flex_none()
            .px(px(16.0))
            .bg(colours.chin)
            .border_t_1()
            .border_color(colours.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(left_status)
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .id("store-review-cancel")
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(subtle_surface(&colours))
                            .border_1()
                            .border_color(colours.hairline)
                            .flex()
                            .items_center()
                            .when(!installing, |el| el.cursor_pointer())
                            .text_size(px(11.5))
                            .text_color(if installing { colours.meta } else { colours.text })
                            .when(!installing, |el| {
                                el.on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("cancel store review", || view.store_cancel_review(cx))
                                }))
                            })
                            .child("Cancel"),
                    )
                    .child(
                        div()
                            .id("store-review-install")
                            .h(px(26.0))
                            .px(px(12.0))
                            .rounded(px(6.0))
                            .bg(if can_install {
                                cta_bg
                            } else {
                                subtle_surface(&colours)
                            })
                            .flex()
                            .items_center()
                            .when(can_install, |el| el.cursor_pointer())
                            .text_size(px(11.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if can_install { cta_fg } else { colours.meta })
                            .when(can_install, |el| {
                                el.on_click(cx.listener(|view, _: &ClickEvent, _, cx| {
                                    guard("accept store install", || view.store_accept_install(cx))
                                }))
                            })
                            .child(if busy { "Installing..." } else { "Install" }),
                    ),
            );

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(body)
            .child(chin)
            .into_any_element()
    }
}
