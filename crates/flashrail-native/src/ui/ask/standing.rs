//! What stands between the composer and the next answer, said just above it: the health banner of
//! the open conversation (with none open, of the default for new chats), the banner for a key
//! typed into the composer with its Add this key check, where the keyboard goes as they come and
//! go, and the glass cards the chip and the tally show.

use std::time::Duration;

use flashrail_core::ai::catalog::recognize::Screened;
use flashrail_core::ai::catalog::{
    offers, words, FixAction, Health, KeyButton, KeyCheck, Standing, Verdict,
};
use flashrail_core::ai::provider::Provider;
use flashrail_core::launcher::hint;
use gpui_kit::base::input::Paste;
use gpui_kit::{
    anchored, deferred, div, point, prelude::*, px, Anchor, AnyElement, Bounds, ClickEvent,
    Context, Focusable, FontWeight, KeystrokeEvent, Pixels, Role, SharedString, Window,
};

use super::{AskView, LABEL_TEXT, META_TEXT};
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{HINT_RADIUS, META_LINE, META_SIZE};
use crate::ui::theme;

const RADIUS: f32 = 10.0;
const PAD: f32 = 12.0;
const GAP: f32 = 10.0;
const BUTTON_GAP: f32 = 8.0;
const GLYPH: f32 = 14.0;
const WORDS_LINE: f32 = 18.0;
const BUTTON_HEIGHT: f32 = 26.0;
const BUTTON_RADIUS: f32 = 6.0;
const BUTTON_PAD: f32 = 10.0;
const TIP_GAP: f32 = 6.0;
const TIP_LINE_GAP: f32 = 6.0;
const GLYPH_TOP: f32 = 3.0;
const DANGER_FILL: f32 = 0.14;
const DANGER_HOVER: f32 = 0.22;
const DANGER_BORDER: f32 = 0.45;
const CHECKING_LONG: Duration = Duration::from_secs(4);
const VERDICT_HOLDS: Duration = Duration::from_secs(6);
const REPLACE_ARMED: Duration = Duration::from_secs(4);
const ADD_THIS_KEY: &str = "Add this key";
const DONE: &str = "Done";
const ADD_THESE_KEYS: &str = "Add these keys";
const STOP_CHECKING: &str = "Stop checking";
const EDIT_MESSAGE: &str = "Edit message";
const CHECKING: &str = "Checking\u{2026}";
const KEY_GLYPH: &str = "key";
const WARNING_GLYPH: &str = "warning";

/// What a banner button does.
#[derive(Debug, Clone, PartialEq)]
pub enum Press {
    Fix(FixAction),
    AddKey,
    AddKeys,
    StopChecking,
    EditMessage,
    Done,
    Key(KeyButton),
}

/// One banner button: its words, what it does, and whether it can be pressed now.
#[derive(Debug, Clone, PartialEq)]
pub struct BannerButton {
    pub label: String,
    pub press: Press,
    pub enabled: bool,
}

/// The banner above the composer: its glyph, its words (a line per key for several) and buttons.
#[derive(Debug, Clone, PartialEq)]
pub struct Banner {
    pub words: String,
    pub buttons: Vec<BannerButton>,
    pub glyph: Option<&'static str>,
}

/// Where Add this key, or Add these keys, stands.
pub(super) enum Check {
    Idle,
    Checking { long: bool },
    Done(KeyCheck),
    DoneMany(Vec<KeyCheck>),
    Failed(String),
}

/// A message held back because it holds a key, whether that is all it holds, and its check;
/// `kept` holds a saved key's banner open for its buttons, `armed` waits for Replace's second
/// press.
pub(super) struct Pasted {
    pub(super) screened: Screened,
    pub(super) only_key: bool,
    pub(super) check: Check,
    pub(super) round: u64,
    pub(super) armed: bool,
    pub(super) kept: bool,
}

fn taken(check: &KeyCheck) -> bool {
    check.saved || check.verdict == Verdict::AlreadyAdded
}

fn keeps_banner(check: &KeyCheck) -> bool {
    check.saved
        && check.buttons.iter().any(|button| {
            matches!(
                button,
                KeyButton::UseForNewChats { .. } | KeyButton::ReplaceInstead { .. }
            )
        })
}

fn said(words: String) -> KeyCheck {
    KeyCheck {
        words,
        saved: true,
        ..KeyCheck::default()
    }
}

/// The armed Replace button's rest label, which keeps the button at its rest width.
pub(super) fn rest_label(button: &BannerButton) -> Option<String> {
    let Press::Key(key @ KeyButton::ReplaceInstead { .. }) = &button.press else {
        return None;
    };
    let rest = words::key_button(key);
    (rest != button.label).then_some(rest)
}

/// A standing as a banner: its sentence and a button per fix, the key glyph when no key is set.
pub(super) fn standing_banner(standing: &Standing) -> Banner {
    Banner {
        words: standing.sentence.clone(),
        buttons: standing
            .fixes
            .iter()
            .map(|fix| BannerButton {
                label: fix.label.clone(),
                press: Press::Fix(fix.action.clone()),
                enabled: true,
            })
            .collect(),
        glyph: Some(if standing.health == Health::NoKey {
            KEY_GLYPH
        } else {
            WARNING_GLYPH
        }),
    }
}

#[derive(Clone, Copy)]
enum KeyMode {
    Add,
    Unchecked,
}

/// What the pointer rests on that shows a glass card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TipOn {
    Chip,
    Tally,
    Fix(usize),
    Again,
}

impl Pasted {
    fn kept_banner(&self, check: &KeyCheck, open: Option<&str>) -> Banner {
        let mut buttons = Vec::new();
        for button in &check.buttons {
            if let KeyButton::UseForNewChats {
                provider_id,
                model,
                model_name,
                ..
            } = button
            {
                buttons.push(match open {
                    Some(chat_model) => {
                        let (model, label) =
                            offers::continue_label(&check.offers, chat_model, model, model_name);
                        BannerButton {
                            label,
                            press: Press::Fix(FixAction::Switch {
                                provider: provider_id.clone(),
                                model,
                            }),
                            enabled: true,
                        }
                    }
                    None => BannerButton {
                        label: words::key_button(button),
                        press: Press::Fix(FixAction::SetDefault {
                            provider: provider_id.clone(),
                            model: model.clone(),
                        }),
                        enabled: true,
                    },
                });
            }
        }
        buttons.push(BannerButton {
            label: DONE.to_string(),
            press: Press::Done,
            enabled: true,
        });
        for button in &check.buttons {
            if let KeyButton::ReplaceInstead { old, .. } = button {
                buttons.push(BannerButton {
                    label: if self.armed {
                        words::confirm_replace(old)
                    } else {
                        words::key_button(button)
                    },
                    press: Press::Key(button.clone()),
                    enabled: true,
                });
            }
        }
        Banner {
            words: check.words.clone(),
            buttons,
            glyph: Some(KEY_GLYPH),
        }
    }

    fn banner(&self, open: Option<&str>) -> Banner {
        let service = self.screened.service;
        let edit = BannerButton {
            label: EDIT_MESSAGE.to_string(),
            press: Press::EditMessage,
            enabled: true,
        };
        let add = |label: &str, enabled: bool| BannerButton {
            label: label.to_string(),
            press: Press::AddKey,
            enabled,
        };
        match &self.check {
            Check::Idle if self.screened.several => Banner {
                words: self.screened.words.clone(),
                buttons: vec![
                    BannerButton {
                        label: ADD_THESE_KEYS.to_string(),
                        press: Press::AddKeys,
                        enabled: true,
                    },
                    edit,
                ],
                glyph: Some(KEY_GLYPH),
            },
            Check::Idle => Banner {
                words: if self.only_key {
                    words::pasted_key_offer(service)
                } else {
                    self.screened.words.clone()
                },
                buttons: vec![add(ADD_THIS_KEY, true), edit],
                glyph: Some(KEY_GLYPH),
            },
            Check::Checking { long } => Banner {
                words: if *long {
                    words::checking_long(service)
                } else {
                    words::checking(service)
                },
                buttons: vec![
                    add(CHECKING, false),
                    BannerButton {
                        label: STOP_CHECKING.to_string(),
                        press: Press::StopChecking,
                        enabled: true,
                    },
                    edit,
                ],
                glyph: None,
            },
            Check::Done(check) if self.kept => self.kept_banner(check, open),
            Check::Done(check) if taken(check) => Banner {
                words: check.words.clone(),
                buttons: Vec::new(),
                glyph: Some(KEY_GLYPH),
            },
            Check::Done(check) => Banner {
                words: check.words.clone(),
                buttons: check
                    .buttons
                    .iter()
                    .filter(|button| !matches!(button, KeyButton::OpenChat | KeyButton::ChooseService))
                    .map(|button| BannerButton {
                        label: words::key_button(button),
                        press: Press::Key(button.clone()),
                        enabled: true,
                    })
                    .chain(std::iter::once(edit))
                    .collect(),
                glyph: Some(WARNING_GLYPH),
            },
            Check::DoneMany(checks) => {
                let any = checks.iter().any(taken);
                Banner {
                    words: checks
                        .iter()
                        .map(|check| check.words.clone())
                        .collect::<Vec<_>>()
                        .join("\n"),
                    buttons: if any { Vec::new() } else { vec![edit] },
                    glyph: Some(if any { KEY_GLYPH } else { WARNING_GLYPH }),
                }
            }
            Check::Failed(words) => Banner {
                words: words.clone(),
                buttons: vec![BannerButton {
                    label: DONE.to_string(),
                    press: Press::Done,
                    enabled: true,
                }],
                glyph: Some(WARNING_GLYPH),
            },
        }
    }
}

impl AskView {
    /// The standing the health banner shows: the open conversation's, or the default's when
    /// none is open or the open one follows the default. Nothing when it works, or in the
    /// launcher.
    pub(super) fn banner_standing(&self) -> Option<&Standing> {
        if self.embedded || self.shows_setup() {
            return None;
        }
        let standing = match self.open_summary().and_then(|summary| summary.who.as_ref()) {
            Some(who) if !who.follows_default => &who.standing,
            _ => self.ready.standing.as_ref()?,
        };
        (standing.health != Health::Works).then_some(standing)
    }

    /// The banner above the composer, when one shows: a key held back first, else the health
    /// banner.
    pub fn banner(&self) -> Option<Banner> {
        if self.embedded {
            return None;
        }
        if let Some(pasted) = &self.pasted {
            let open = self.open_summary().map(|summary| {
                summary
                    .who
                    .as_ref()
                    .map_or("", |who| who.model.as_str())
            });
            return Some(pasted.banner(open));
        }
        self.banner_standing().map(standing_banner)
    }

    /// Whether the health banner speaks of the default for new chats rather than this chat.
    pub(super) fn banner_for_default(&self) -> bool {
        self.open_summary()
            .and_then(|summary| summary.who.as_ref())
            .is_none_or(|who| who.follows_default)
    }

    /// Which banner button has the keyboard.
    pub fn banner_focused(&self, window: &Window) -> Option<usize> {
        self.banner_focus
            .iter()
            .position(|handle| handle.is_focused(window))
    }

    /// Holds a message that carries a key back: the banner says so and offers to add it.
    pub(super) fn hold_pasted(&mut self, screened: Screened, only_key: bool) {
        self.key_rounds = self.key_rounds.wrapping_add(1);
        self.pasted = Some(Pasted {
            screened,
            only_key,
            check: Check::Idle,
            round: self.key_rounds,
            armed: false,
            kept: false,
        });
    }

    /// Lets go of a kept banner: on resume, on a new chat, on closing the open chat, and when its
    /// key (or a Replace target it names) leaves `providers`.
    pub(super) fn drop_kept_banner(&mut self, providers: Option<&[Provider]>) {
        let Some(pasted) = self.pasted.as_mut().filter(|pasted| pasted.kept) else {
            return;
        };
        let Some(providers) = providers else {
            self.pasted = None;
            return;
        };
        let drop = match &mut pasted.check {
            Check::Done(check) => {
                let own_gone = check
                    .provider_id
                    .as_ref()
                    .is_some_and(|id| !providers.iter().any(|provider| &provider.id == id));
                if own_gone {
                    true
                } else {
                    check.buttons.retain(|button| match button {
                        KeyButton::ReplaceInstead { old_id, .. } => {
                            providers.iter().any(|provider| &provider.id == old_id)
                        }
                        _ => true,
                    });
                    !keeps_banner(check)
                }
            }
            _ => false,
        };
        if drop {
            self.pasted = None;
        }
    }

    /// The provider id a kept pasted banner is offering to act on, if any.
    pub(super) fn kept_banner_provider(&self) -> Option<&str> {
        self.pasted
            .as_ref()
            .filter(|pasted| pasted.kept)
            .and_then(|pasted| match &pasted.check {
                Check::Done(check) => check.provider_id.as_deref(),
                _ => None,
            })
    }

    /// Lets go of an armed Replace, as Escape does; whether one was waiting.
    pub(super) fn disarm_replace(&mut self) -> bool {
        match self.pasted.as_mut().filter(|pasted| pasted.armed) {
            Some(pasted) => {
                pasted.armed = false;
                true
            }
            None => false,
        }
    }

    fn arm_replace(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.armed = true;
        let round = pasted.round;
        self.replace_armings = self.replace_armings.wrapping_add(1);
        let arming = self.replace_armings;
        if let Some(handle) = self.banner_focus.get(at).cloned() {
            window.focus(&handle, cx);
        }
        cx.spawn(async move |view, cx| {
            polled("ask replace disarm", async move {
                cx.background_executor().timer(REPLACE_ARMED).await;
                let _ = view.update(cx, |view, cx| {
                    if view.replace_armings != arming {
                        return;
                    }
                    if let Some(pasted) = view
                        .pasted
                        .as_mut()
                        .filter(|pasted| pasted.round == round && pasted.armed)
                    {
                        pasted.armed = false;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn settle_pasted(&mut self, words: String, cx: &mut Context<Self>) {
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.check = Check::Done(said(words));
        pasted.kept = false;
        pasted.armed = false;
        let round = pasted.round;
        self.hold_verdict(round, cx);
    }

    fn settle_pasted_error(&mut self, words: String) {
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.check = Check::Failed(words);
        pasted.kept = false;
        pasted.armed = false;
    }

    fn settle_pasted_after(
        &mut self,
        answer: super::brain::Answer<Result<String, String>>,
        cx: &mut Context<Self>,
    ) {
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.kept = false;
        pasted.armed = false;
        let round = pasted.round;
        cx.spawn(async move |view, cx| {
            polled("ask pasted key answer", async move {
                let answered = answer.await;
                let _ = view.update(cx, |view, cx| {
                    if view.pasted.as_ref().is_some_and(|pasted| pasted.round == round) {
                        match answered {
                            Ok(words) => view.settle_pasted(words, cx),
                            Err(why) => view.settle_pasted_error(why),
                        }
                    }
                    view.refresh_ready(cx);
                    view.refresh_conversations(cx);
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    fn take_key_out(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        if !text.contains(key) {
            return;
        }
        let spaced = format!(" {key}");
        let rest = if text.contains(&spaced) {
            text.replacen(&spaced, "", 1)
        } else {
            text.replacen(key, "", 1)
        };
        let rest = rest.trim().to_string();
        self.composer
            .update(cx, |input, cx| input.set_value(rest, window, cx));
    }

    fn select_key(&mut self, key: &str, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().to_string();
        if let Some(start) = text.find(key) {
            self.composer.update(cx, |input, cx| {
                input.set_selected_range(start..start + key.len(), cx)
            });
        }
    }

    /// Presses banner button `at`; the keyboard then goes back to the composer.
    pub fn press_banner(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(button) = self
            .banner()
            .and_then(|banner| banner.buttons.into_iter().nth(at))
        else {
            return;
        };
        if !button.enabled {
            return;
        }
        let opens_picker = button.press == Press::Fix(FixAction::OpenPicker);
        let kept = self.pasted.as_ref().is_some_and(|pasted| pasted.kept);
        let mut arms = false;
        let mut select = None;
        match button.press {
            Press::Fix(FixAction::Switch { provider, model }) if kept => {
                if let (Some(conversation), Some(pasted)) =
                    (self.conversation_id(), self.pasted.as_mut())
                {
                    pasted.kept = false;
                    pasted.armed = false;
                    let round = pasted.round;
                    let answer = self.brain.ai_fix(conversation, provider, model);
                    cx.spawn(async move |view, cx| {
                        polled("ask pasted key continue", async move {
                            let answered = answer.await;
                            let _ = view.update(cx, |view, cx| {
                                let same = view
                                    .pasted
                                    .as_ref()
                                    .is_some_and(|pasted| pasted.round == round);
                                match answered {
                                    Ok(list) => {
                                        view.take_conversations(list);
                                        if same {
                                            view.settle_pasted(
                                                words::this_chat_uses_this_key(),
                                                cx,
                                            );
                                        }
                                        view.refresh_ready(cx);
                                    }
                                    Err(why) => {
                                        if same {
                                            view.settle_pasted_error(why);
                                        }
                                    }
                                }
                                cx.notify();
                            });
                        })
                        .await
                    })
                    .detach();
                }
            }
            Press::Fix(FixAction::SetDefault { provider, model }) if kept => {
                let answer = self.brain.ai_set_default(provider, model);
                self.settle_pasted_after(answer, cx);
            }
            Press::Key(KeyButton::ReplaceInstead {
                provider_id,
                old_id,
                ..
            }) if kept => {
                if self.pasted.as_ref().is_some_and(|pasted| pasted.armed) {
                    let answer = self.brain.ai_replace_key(provider_id, old_id);
                    self.settle_pasted_after(answer, cx);
                } else {
                    arms = true;
                    self.arm_replace(at, window, cx);
                }
            }
            Press::Done => self.pasted = None,
            Press::Fix(action) => self.run_fix(action, window, cx),
            Press::AddKey | Press::Key(KeyButton::CheckAgain) => {
                self.check_pasted(KeyMode::Add, window, cx)
            }
            Press::AddKeys => self.check_pasted_keys(window, cx),
            Press::StopChecking => self.stop_checking(),
            Press::Key(KeyButton::SaveAnyway) => self.check_pasted(KeyMode::Unchecked, window, cx),
            Press::EditMessage => {
                select = self.pasted.take().map(|pasted| pasted.screened.key);
            }
            Press::Key(
                KeyButton::ChooseService
                | KeyButton::OpenChat
                | KeyButton::UseForNewChats { .. }
                | KeyButton::NameKey { .. }
                | KeyButton::ReplaceInstead { .. },
            ) => {}
        }
        if !opens_picker && !arms {
            self.composer.update(cx, |input, cx| input.focus(window, cx));
        }
        if let Some(key) = select {
            self.select_key(&key, cx);
        }
        cx.notify();
    }

    fn stop_checking(&mut self) {
        let checking = self
            .pasted
            .as_ref()
            .is_some_and(|pasted| matches!(pasted.check, Check::Checking { .. }));
        if !checking {
            return;
        }
        self.brain.ai_cancel_key_check();
        self.key_rounds = self.key_rounds.wrapping_add(1);
        let round = self.key_rounds;
        if let Some(pasted) = self.pasted.as_mut() {
            pasted.check = Check::Idle;
            pasted.round = round;
        }
    }

    pub(super) fn run_fix(&mut self, action: FixAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            FixAction::Switch { provider, model } => self.fix_to(provider, model, cx),
            FixAction::SetDefault { provider, model } => {
                let answer = self.brain.ai_set_default(provider, model);
                cx.spawn(async move |view, cx| {
                    polled("ask set default", async move {
                        let set = answer.await;
                        let _ = view.update(cx, |view, cx| {
                            if let Err(why) = set {
                                view.error = Some(why);
                                view.error_retryable = false;
                            }
                            view.refresh_ready(cx);
                            view.refresh_conversations(cx);
                            cx.notify();
                        });
                    })
                    .await
                })
                .detach();
            }
            FixAction::OpenPicker => {
                if self.picker.is_none() {
                    let for_default = self.banner_for_default();
                    self.open_picker_remembering_focus(false, for_default, window, cx);
                }
            }
            FixAction::OpenSettings { section } => self.brain.open_settings(Some(section)),
            FixAction::OpenUrl { url } => {
                let answer = self.brain.open_url(url);
                cx.spawn(async move |view, cx| {
                    polled("ask banner link", async move {
                        if let Err(why) = answer.await {
                            let _ = view.update(cx, |view, cx| {
                                view.error = Some(why);
                                view.error_retryable = false;
                                cx.notify();
                            });
                        }
                    })
                    .await
                })
                .detach();
            }
        }
    }

    fn check_pasted(&mut self, mode: KeyMode, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self
            .pasted
            .as_ref()
            .is_some_and(|pasted| !matches!(pasted.check, Check::Checking { .. }));
        if !ready {
            return;
        }
        self.key_rounds = self.key_rounds.wrapping_add(1);
        let round = self.key_rounds;
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.check = Check::Checking { long: false };
        pasted.round = round;
        let key = pasted.screened.key.clone();
        let service = Some(pasted.screened.service);
        let answer = match mode {
            KeyMode::Add => self.brain.ai_add_key(key, service),
            KeyMode::Unchecked => self.brain.ai_add_key_unchecked(key, service),
        };
        self.say_when_slow(round, cx);
        cx.spawn_in(window, async move |view, cx| {
            polled("ask key check", async move {
                let check = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    view.key_checked(round, check, window, cx)
                });
            })
            .await
        })
        .detach();
    }

    fn check_pasted_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self
            .pasted
            .as_ref()
            .is_some_and(|pasted| !matches!(pasted.check, Check::Checking { .. }));
        if !ready {
            return;
        }
        self.key_rounds = self.key_rounds.wrapping_add(1);
        let round = self.key_rounds;
        let Some(pasted) = self.pasted.as_mut() else {
            return;
        };
        pasted.check = Check::Checking { long: false };
        pasted.round = round;
        let keys = pasted
            .screened
            .keys
            .iter()
            .map(|(_, key)| key.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let answer = self.brain.ai_add_keys(keys);
        self.say_when_slow(round, cx);
        cx.spawn_in(window, async move |view, cx| {
            polled("ask keys check", async move {
                let checks = answer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    view.keys_checked(round, checks, window, cx)
                });
            })
            .await
        })
        .detach();
    }

    fn say_when_slow(&mut self, round: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            polled("ask key check is slow", async move {
                cx.background_executor().timer(CHECKING_LONG).await;
                let _ = view.update(cx, |view, cx| {
                    if let Some(pasted) = view.pasted.as_mut().filter(|pasted| pasted.round == round) {
                        if let Check::Checking { long } = &mut pasted.check {
                            *long = true;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    fn key_checked(&mut self, round: u64, check: KeyCheck, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pasted) = self.pasted.as_mut().filter(|pasted| pasted.round == round) else {
            return;
        };
        if check.verdict == Verdict::Superseded {
            pasted.check = Check::Idle;
            cx.notify();
            return;
        }
        let key = pasted.screened.key.clone();
        let saved = taken(&check);
        let kept = keeps_banner(&check);
        pasted.check = Check::Done(check);
        pasted.kept = kept;
        pasted.armed = false;
        if saved {
            self.take_key_out(&key, window, cx);
            self.refresh_ready(cx);
            if !kept {
                self.hold_verdict(round, cx);
            }
        }
        cx.notify();
    }

    fn keys_checked(
        &mut self,
        round: u64,
        checks: Vec<KeyCheck>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pasted) = self.pasted.as_mut().filter(|pasted| pasted.round == round) else {
            return;
        };
        let saved: Vec<String> = checks
            .iter()
            .zip(&pasted.screened.keys)
            .filter(|(check, _)| taken(check))
            .map(|(_, (_, key))| key.clone())
            .collect();
        pasted.check = Check::DoneMany(checks);
        if !saved.is_empty() {
            for key in &saved {
                self.take_key_out(key, window, cx);
            }
            self.refresh_ready(cx);
            self.hold_verdict(round, cx);
        }
        cx.notify();
    }

    fn hold_verdict(&mut self, round: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            polled("ask key verdict", async move {
                cx.background_executor().timer(VERDICT_HOLDS).await;
                let _ = view.update(cx, |view, cx| {
                    if view.pasted.as_ref().is_some_and(|pasted| pasted.round == round) {
                        view.pasted = None;
                        cx.notify();
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// A printable key pressed on a banner button is typed into the composer, which takes the
    /// keyboard, and Ctrl+V or Shift+Insert pastes there; Space and Enter stay the button's.
    pub(super) fn typed_on_banner(
        &mut self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let mods = &event.keystroke.modifiers;
        let key = event.keystroke.key.as_str();
        let pastes = (mods.control && !mods.shift && !mods.alt && !mods.platform && key == "v")
            || (mods.shift && !mods.control && !mods.alt && !mods.platform && key == "insert");
        if pastes {
            if self.banner_focused(window).is_none() {
                return false;
            }
            let composer = self.composer.read(cx).focus_handle(cx);
            window.focus(&composer, cx);
            window.defer(cx, |window, cx| window.dispatch_action(Box::new(Paste), cx));
            cx.notify();
            return true;
        }
        if mods.control || mods.alt || mods.platform {
            return false;
        }
        let Some(text) = event.keystroke.key_char.clone() else {
            return false;
        };
        if text.is_empty() || text == " " || text.chars().any(char::is_control) {
            return false;
        }
        if self.banner_focused(window).is_none() {
            return false;
        }
        self.composer.update(cx, |input, cx| {
            input.focus(window, cx);
            input.insert(text, window, cx);
        });
        cx.notify();
        true
    }

    /// Where the keyboard goes as banners come and go: the first button when a conversation was
    /// opened through Fix, or when a banner that blocks sending arrives with the composer empty;
    /// the composer when the button it was on is gone.
    pub(super) fn settle_focus(
        &mut self,
        banner: Option<&Banner>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let composer = self.composer.read(cx).focus_handle(cx);
        let buttons = banner.map_or(0, |banner| banner.buttons.len());
        while self.banner_focus.len() < buttons {
            self.banner_focus.push(cx.focus_handle());
        }
        let owner_focused = self.has_focused_owner(window, cx);
        let lost = self
            .banner_focused(window)
            .is_some_and(|at| at >= buttons);
        if (std::mem::take(&mut self.focus_composer_soon) || lost) && !owner_focused {
            let composer = composer.clone();
            window.defer(cx, move |window, cx| window.focus(&composer, cx));
        }

        let open = self.conversation_id();
        let standing = self.banner_standing();
        let cause = banner.map(|_| {
            (
                open.clone(),
                self.pasted.is_some(),
                standing.map(|standing| standing.health),
            )
        });
        let arrived = cause.is_some() && cause != self.banner_cause;
        let empty = self.composer.read(cx).value().trim().is_empty();
        let blocking = arrived
            && self.pasted.is_none()
            && empty
            && standing.is_some_and(|standing| standing.blocks_send);
        let fixing = self.fix_focus.is_some() && self.fix_focus == open;
        if fixing {
            self.fix_focus = None;
        }
        self.banner_cause = cause;
        let owner_active =
            self.picker.is_some() || self.row_menu.is_some() || owner_focused;
        if fixing || (blocking && !owner_active) {
            let first = banner.and_then(|banner| banner.buttons.iter().position(|button| button.enabled));
            if let Some(handle) = first.and_then(|at| self.banner_focus.get(at)).cloned() {
                window.defer(cx, move |window, cx| window.focus(&handle, cx));
            }
        }
    }

    /// The banner: its glyph, its words, and its buttons, each reachable by the keyboard in
    /// order.
    pub(super) fn render_banner(
        &self,
        banner: &Banner,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.tokens;
        let colours = theme::colours_of(&self.look);
        let glyph = banner.glyph.and_then(|mark| {
            crate::ui::extension::icon::render_phosphor_mark(
                mark,
                GLYPH,
                t.text_secondary,
                t.light,
                &mut self.icons.borrow_mut(),
            )
        });
        let mut row = div().flex().flex_wrap().gap(px(BUTTON_GAP));
        for (at, button) in banner.buttons.iter().enumerate() {
            let handle = self.banner_focus.get(at).cloned();
            let focused = handle.as_ref().is_some_and(|handle| handle.is_focused(window));
            let enabled = button.enabled;
            let key = SharedString::from(format!("ask-banner-btn-{at}"));
            let hovered = enabled && self.is_hovered(&key);
            let armed = rest_label(button).is_some();
            let quiet = matches!(
                button.press,
                Press::Done | Press::Key(KeyButton::ReplaceInstead { .. })
            );
            let mut element = div()
                .id(("ask-banner-btn", at))
                .debug_selector(move || format!("ask-banner-btn-{at}"))
                .role(Role::Button)
                .aria_label(button.label.clone())
                .h(px(BUTTON_HEIGHT))
                .px(px(BUTTON_PAD))
                .flex_none()
                .rounded(px(BUTTON_RADIUS))
                .bg(if armed {
                    colours
                        .danger
                        .opacity(if hovered { DANGER_HOVER } else { DANGER_FILL })
                } else if hovered {
                    theme::fill_3(t.light)
                } else {
                    theme::fill_2(t.light)
                })
                .on_hover(cx.listener(move |view, over: &bool, _, cx| {
                    guard("ask banner button hover", || view.set_hovered(key.clone(), *over, cx))
                }))
                .flex()
                .items_center()
                .text_size(px(LABEL_TEXT))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if !enabled {
                    t.text_muted
                } else if armed {
                    colours.danger_text
                } else if quiet {
                    t.text_secondary
                } else {
                    t.text_primary
                })
                .border_1()
                .border_color(if focused {
                    colours.card.focus
                } else if armed {
                    colours.danger.opacity(DANGER_BORDER)
                } else {
                    gpui_kit::transparent_black()
                });
            element = match rest_label(button) {
                Some(rest) => element
                    .relative()
                    .child(div().invisible().child(rest))
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(px(BUTTON_PAD))
                            .flex()
                            .items_center()
                            .child(button.label.clone()),
                    ),
                None => element.child(button.label.clone()),
            };
            if let Some(handle) = &handle {
                element = element.track_focus(handle).tab_index(at as isize);
            }
            if enabled {
                element = element
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        guard("ask banner button", || view.press_banner(at, window, cx))
                    }));
            }
            row = row.child(element);
        }
        div()
            .id("ask-banner")
            .debug_selector(|| "ask-banner".to_string())
            .w_full()
            .p(px(PAD))
            .rounded(px(RADIUS))
            .bg(theme::fill_1(t.light))
            .border_1()
            .border_color(theme::hairline(t.light))
            .flex()
            .items_start()
            .gap(px(GAP))
            .children(glyph.map(|glyph| div().pt(px(GLYPH_TOP)).flex_none().child(glyph)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(BUTTON_GAP))
                    .child(
                        div()
                            .debug_selector(|| "ask-banner-words".to_string())
                            .flex()
                            .flex_col()
                            .text_size(px(META_TEXT))
                            .line_height(px(WORDS_LINE))
                            .text_color(t.text_primary)
                            .children(banner.words.lines().map(|line| div().child(line.to_string()))),
                    )
                    .when(!banner.buttons.is_empty(), |words| words.child(row)),
            )
            .into_any_element()
    }

    /// The pointer came onto something with a glass card, or left it: once it rests there for
    /// the launcher's tooltip rest, the card shows; leaving hides it.
    pub(super) fn tip_hovered(&mut self, on: TipOn, over: bool, cx: &mut Context<Self>) {
        if !over {
            if self.tip.is_some_and(|(at, _, _)| at == on) {
                self.tip = None;
                cx.notify();
            }
            return;
        }
        self.tip_rests = self.tip_rests.wrapping_add(1);
        let rest = self.tip_rests;
        self.tip = Some((on, rest, false));
        cx.spawn(async move |view, cx| {
            polled("ask card rest", async move {
                cx.background_executor().timer(hint::REST).await;
                let _ = view.update(cx, |view, cx| {
                    if let Some((_, at, shown)) = view.tip.as_mut() {
                        if *at == rest {
                            *shown = true;
                            cx.notify();
                        }
                    }
                });
            })
            .await
        })
        .detach();
    }

    /// The glass card goes, and a rest still running shows nothing.
    pub(super) fn hide_tip(&mut self, cx: &mut Context<Self>) {
        if self.tip.take().is_some() {
            cx.notify();
        }
    }

    /// Whether the card on `on` shows.
    pub(super) fn tip_shown(&self, on: TipOn) -> bool {
        self.tip.is_some_and(|(at, _, shown)| at == on && shown)
    }

    /// A glass card of `lines` on the launcher's tooltip glass, over `opener`, its `right` edge
    /// or its left lined up with the opener's.
    pub(super) fn glass_card(
        &self,
        lines: Vec<String>,
        selector: &'static str,
        opener: Bounds<Pixels>,
        right: bool,
        window: &Window,
    ) -> AnyElement {
        let colours = theme::colours_of(&self.look);
        let glaze = colours.glaze;
        let gaps = lines.len().saturating_sub(1) as f32 * TIP_LINE_GAP;
        let tall: f32 = lines.iter().map(|line| paragraph_height(line, window)).sum();
        let depth = tall + gaps + 2.0 * hint::INSET_Y;
        let wraps = lines.len() > 1;
        let card = crate::ui::glaze::face(glaze.card, HINT_RADIUS, div())
            .debug_selector(move || selector.to_string())
            .relative()
            .max_w(px(hint::MAX_WIDTH))
            .when(wraps, |card| card.w(px(hint::MAX_WIDTH)))
            .whitespace_normal()
            .px(px(hint::INSET_X))
            .py(px(hint::INSET_Y))
            .rounded(px(HINT_RADIUS))
            .shadow(crate::ui::launcher::popover_shadow(&colours))
            .text_size(px(META_SIZE))
            .line_height(px(META_LINE))
            .text_color(colours.text)
            .child(glaze.menu_rim(HINT_RADIUS, depth))
            .child(glaze.menu_spec(HINT_RADIUS, hint::MAX_WIDTH))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .gap(px(TIP_LINE_GAP))
                    .children(lines.into_iter().map(|line| div().child(line))),
            );
        let corner = if right {
            (Anchor::BottomRight, Anchor::TopRight)
        } else {
            (Anchor::BottomLeft, Anchor::TopLeft)
        };
        deferred(
            anchored()
                .anchor(corner.0)
                .attach(opener, corner.1)
                .offset(point(px(0.0), px(-TIP_GAP)))
                .snap_to_window()
                .child(card),
        )
        .with_priority(theme::LAYER_TIP)
        .into_any_element()
    }
}

fn paragraph_height(text: &str, window: &Window) -> f32 {
    let run = window.text_style().to_run(text.len());
    window
        .text_system()
        .shape_text(
            SharedString::from(text.to_string()),
            px(META_SIZE),
            &[run],
            Some(px(hint::MAX_WIDTH - 2.0 * hint::INSET_X)),
            None,
        )
        .map_or(META_LINE, |shaped| {
            shaped
                .iter()
                .map(|line| f32::from(line.size(px(META_LINE)).height))
                .sum()
        })
}
