//! The launcher's Answer mode: a question asked with Tab answered in place under the field, in
//! compact and full mode alike, by the AI Chat window's own transcript ([`AskView::embedded`]).
//! The field is the composer for follow-ups, and what each key does is worked out once
//! ([`enter_does`], [`escape_does`], [`ctrl_enter_does`]) for both the keys and the foot.

use flashrail_core::commands::ai::AskOpen;
use flashrail_core::launcher::footer;
use flashrail_core::launcher::keys::KeyInput;
use gpui_kit::{div, prelude::*, px, AnyElement, Context, Entity, FontWeight, Subscription, Window};

use crate::ui::ask::AskView;
use crate::ui::foot;
use crate::ui::guard::{guard, polled};
use crate::ui::launcher::{
    LauncherMode, LauncherView, META_SIZE, SPECTRAL_META_SIZE, SPLIT_AFTER, SPLIT_HEIGHT,
};

/// What the field says while an answer is up: it takes the next question.
pub const FOLLOW_UP: &str = "Ask a follow-up\u{2026}";
/// The back control's name in Answer mode, the Quick AI control's own.
pub const CRUMB: &str = flashrail_core::launcher::chip::QUICK_AI;
/// What the status line says once the answer is on the clipboard.
pub const COPIED: &str = "Copied the answer.";
/// How far an arrow and a page key move the answer.
const LINE_STEP: f32 = 48.0;
const PAGE_STEP: f32 = 240.0;

/// The answer on screen, and the launcher drawn again whenever it changes.
pub struct AnswerState {
    pub view: Entity<AskView>,
    _changed: Subscription,
}

/// Where the answer is, as the keys and the foot read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moment {
    /// A card asks to allow something.
    pub asking: bool,
    /// The answer is still arriving.
    pub answering: bool,
    /// Something other than spaces is typed in the field.
    pub typed: bool,
    /// An answer with words to copy is on screen.
    pub answered: bool,
}

/// What a key does in Answer mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    Allow,
    NotNow,
    Stop,
    Ask,
    Copy,
    Continue,
    Back,
    Clear,
}

impl Offer {
    /// The foot's control for it: its id, its keys and its words. Clearing the field is not
    /// offered, as Escape is not on the root's foot.
    fn hint(self) -> Option<(&'static str, &'static str, &'static str)> {
        Some(match self {
            Offer::Allow => ("answer-allow", "Enter", "Allow"),
            Offer::NotNow => ("answer-not-now", "Esc", "Not now"),
            Offer::Stop => ("answer-stop", "Esc", "Stop"),
            Offer::Ask => ("answer-ask", "Enter", "Ask"),
            Offer::Copy => ("answer-copy", "Enter", "Copy Answer"),
            Offer::Continue => ("answer-continue", "Ctrl+Enter", "Continue in AI Chat"),
            Offer::Back => ("answer-back", "Esc", "Back"),
            Offer::Clear => return None,
        })
    }

    /// What a press on its control does.
    fn pressed(self) -> fn(&mut LauncherView, &mut Window, &mut Context<LauncherView>) {
        match self {
            Offer::Allow => |view, window, cx| view.answer_run(Offer::Allow, window, cx),
            Offer::NotNow => |view, window, cx| view.answer_run(Offer::NotNow, window, cx),
            Offer::Stop => |view, window, cx| view.answer_run(Offer::Stop, window, cx),
            Offer::Ask => |view, window, cx| view.answer_run(Offer::Ask, window, cx),
            Offer::Copy => |view, window, cx| view.answer_run(Offer::Copy, window, cx),
            Offer::Continue => |view, window, cx| view.answer_run(Offer::Continue, window, cx),
            Offer::Back => |view, window, cx| view.answer_run(Offer::Back, window, cx),
            Offer::Clear => |view, window, cx| view.answer_run(Offer::Clear, window, cx),
        }
    }
}

/// What Enter does at `now`: a card's Allow, the follow-up typed, else a copy of the answer.
pub fn enter_does(now: Moment) -> Option<Offer> {
    if now.asking {
        Some(Offer::Allow)
    } else if now.answering {
        None
    } else if now.typed {
        Some(Offer::Ask)
    } else if now.answered {
        Some(Offer::Copy)
    } else {
        None
    }
}

/// What Escape does at `now`: refuses a card, stops an answer arriving, empties the field, and
/// otherwise goes back to the search.
pub fn escape_does(now: Moment) -> Offer {
    if now.asking {
        Offer::NotNow
    } else if now.answering {
        Offer::Stop
    } else if now.typed {
        Offer::Clear
    } else {
        Offer::Back
    }
}

/// What Ctrl+Enter does at `now`: the conversation moves to AI Chat once nothing is arriving.
pub fn ctrl_enter_does(now: Moment) -> Option<Offer> {
    (!now.asking && !now.answering).then_some(Offer::Continue)
}

/// What the foot offers at `now`, in order: Enter's, Ctrl+Enter's, then Escape's. Nothing while
/// a card is up: its own buttons carry Enter and Esc beside Allow and Not now.
pub fn offers(now: Moment) -> Vec<Offer> {
    if now.asking {
        return Vec::new();
    }
    [enter_does(now), ctrl_enter_does(now), Some(escape_does(now))]
        .into_iter()
        .flatten()
        .filter(|offer| offer.hint().is_some())
        .collect()
}

/// Why a key does nothing at `now`, for the status line.
pub fn why_not(now: Moment) -> &'static str {
    if now.asking {
        "Allow or refuse the request first."
    } else if now.answering {
        "The answer is still arriving. Esc stops it."
    } else {
        "There is no answer to copy yet."
    }
}

impl LauncherView {
    /// Answers `question` in place: a new conversation asked at once, drawn under the field,
    /// which empties to take the follow-up.
    pub(crate) fn open_answer(
        &mut self,
        question: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.leave_current_mode(window, cx);
        self.panel = None;
        self.not_drawn = None;
        self.status.clear();
        self.undo = None;
        self.undo_selection = None;
        let brain = self.brain.ask_brain();
        let (look, face, reduce_motion) = (self.look, self.face.clone(), self.reduce_motion());
        let view = cx.new(|cx| AskView::embedded(brain, look, face, window, cx));
        view.update(cx, |view, cx| {
            view.set_reduce_motion(reduce_motion, cx);
            view.ask(question, cx);
        });
        let changed = cx.observe(&view, |_, _, cx| {
            guard("the launcher's answer changing", || cx.notify())
        });
        self.mode = LauncherMode::Answer(AnswerState {
            view,
            _changed: changed,
        });
        self.field.update(cx, |field, cx| {
            field.set_value("", window, cx);
            field.set_placeholder(FOLLOW_UP, window, cx);
            field.focus(window, cx);
        });
        self.settle(cx);
        cx.notify();
    }

    /// The answer drawn under the field, while Answer mode is up.
    pub fn answer_view(&self) -> Option<&Entity<AskView>> {
        match &self.mode {
            LauncherMode::Answer(state) => Some(&state.view),
            _ => None,
        }
    }

    /// Where the answer is now.
    pub fn answer_moment(&self, cx: &gpui_kit::App) -> Moment {
        let Some(view) = self.answer_view() else {
            return Moment::default();
        };
        let answer = view.read(cx);
        Moment {
            asking: answer.asking.is_some(),
            answering: answer.streaming,
            typed: !self.query(cx).trim().is_empty(),
            answered: answer.answer_text().is_some(),
        }
    }

    /// A key in Answer mode, answering whether it was taken; what is not goes to the field. A
    /// key held down does nothing again on its repeats.
    pub(crate) fn answer_key(
        &mut self,
        input: &KeyInput,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let plain = !input.ctrl && !input.alt && !input.shift && !input.meta;
        let ctrl_only = input.ctrl && !input.alt && !input.shift && !input.meta;
        let now = self.answer_moment(cx);
        let wanted = match input.key.as_str() {
            "Escape" if plain => Some(Some(escape_does(now))),
            "Enter" if plain => Some(enter_does(now)),
            "Enter" if ctrl_only => Some(ctrl_enter_does(now)),
            "Tab" if plain => Some(enter_does(now).filter(|offer| *offer == Offer::Ask)),
            "Up" | "ArrowUp" if plain => return self.answer_scroll(-LINE_STEP, cx),
            "Down" | "ArrowDown" if plain => return self.answer_scroll(LINE_STEP, cx),
            "PageUp" if plain => return self.answer_scroll(-PAGE_STEP, cx),
            "PageDown" if plain => return self.answer_scroll(PAGE_STEP, cx),
            _ => None,
        };
        let Some(offer) = wanted else {
            return false;
        };
        if input.repeat {
            return true;
        }
        match offer {
            Some(offer) => self.answer_run(offer, window, cx),
            None if input.key == "Tab" && !now.typed => {}
            None => self.answer_says(why_not(now), cx),
        }
        true
    }

    fn answer_scroll(&mut self, delta: f32, cx: &mut Context<Self>) -> bool {
        if let Some(view) = self.answer_view().cloned() {
            view.update(cx, |view, cx| view.scroll_by(delta, cx));
        }
        true
    }

    fn answer_says(&mut self, words: &str, cx: &mut Context<Self>) {
        self.status = words.to_string();
        cx.notify();
    }

    /// Does what `offer` names, by key or by a press on the foot.
    pub(crate) fn answer_run(&mut self, offer: Offer, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.answer_view().cloned() else {
            return;
        };
        match offer {
            Offer::Allow => view.update(cx, |view, cx| view.decide(true, cx)),
            Offer::NotNow => view.update(cx, |view, cx| view.decide(false, cx)),
            Offer::Stop => {
                view.update(cx, |view, _| view.stop());
            }
            Offer::Ask => {
                let question = self.query(cx);
                if view.update(cx, |view, cx| view.follow_up(&question, cx)) {
                    self.status.clear();
                    self.field
                        .update(cx, |field, cx| field.set_value("", window, cx));
                } else if let Some(words) = view.read(cx).refused().map(str::to_string) {
                    self.answer_says(&words, cx);
                } else {
                    let now = self.answer_moment(cx);
                    self.answer_says(why_not(now), cx);
                }
            }
            Offer::Copy => {
                let words = view.read(cx).answer_text();
                self.answer_copy(words, cx);
            }
            Offer::Continue => {
                let intent = view
                    .read(cx)
                    .conversation_id()
                    .map_or(AskOpen::Default, AskOpen::Resume);
                self.exit_subview_to_root(window, cx);
                self.brain.open_ask(intent);
            }
            Offer::Back => self.exit_subview_to_root(window, cx),
            Offer::Clear => self
                .field
                .update(cx, |field, cx| field.set_value("", window, cx)),
        }
        cx.notify();
    }

    fn answer_copy(&mut self, words: Option<String>, cx: &mut Context<Self>) {
        let Some(words) = words else {
            self.answer_says(why_not(Moment::default()), cx);
            return;
        };
        let answer = self.brain.copy_text(words);
        cx.spawn(async move |view, cx| {
            polled("copy the answer", async move {
                let copied = answer.await;
                let _ = view.update(cx, |view, cx| {
                    view.status = match copied {
                        Ok(()) => COPIED.to_string(),
                        Err(why) => footer::sentence(&why),
                    };
                    cx.notify();
                });
            })
            .await
        })
        .detach();
    }

    /// The answer, in the launcher's body.
    pub(crate) fn render_answer_body(&self) -> AnyElement {
        let Some(view) = self.answer_view() else {
            return div().into_any_element();
        };
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(view.clone())
            .into_any_element()
    }

    /// The foot in Answer mode: the status line, else who answers, on the left; on the right
    /// what Enter, Ctrl+Enter and Escape do now, each pressable, the one that matters most loud.
    pub(crate) fn render_answer_chin(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colours = self.colours;
        self.hints_drawn.clear();
        let now = self.answer_moment(cx);
        let said = if self.status.is_empty() {
            self.answer_view()
                .map(|view| who_answers(&view.read(cx).ready))
                .unwrap_or_default()
        } else {
            self.status.clone()
        };
        let quiet = colours.spectral.map_or(colours.meta, |s| s.heading);
        let split = colours
            .spectral
            .map_or(colours.hairline_strong, |s| s.border);
        let loud = enter_does(now).or(now.answering.then_some(Offer::Stop));
        let offered = offers(now);
        let mut keys = foot::capsule(&colours, "answer-keys").flex_none();
        for (at, offer) in offered.iter().copied().enumerate() {
            let Some((id, chord, words)) = offer.hint() else {
                continue;
            };
            if at > 0 {
                keys = keys.child(
                    div()
                        .w(px(1.))
                        .h(px(SPLIT_HEIGHT))
                        .mr(px(SPLIT_AFTER))
                        .flex_none()
                        .bg(split),
                );
            }
            let ink = if Some(offer) == loud {
                (colours.text, FontWeight::MEDIUM)
            } else {
                (colours.footer, FontWeight::NORMAL)
            };
            keys = keys.child(self.foot_hint(
                id,
                footer::keycaps(chord),
                words.into(),
                ink,
                offer.pressed(),
                cx,
            ));
        }
        let keys = (!offered.is_empty()).then_some(keys);
        let says = !said.is_empty();
        let size = if colours.spectral.is_some() {
            SPECTRAL_META_SIZE
        } else {
            META_SIZE
        };
        foot::row()
            .text_size(px(size))
            .text_color(colours.footer)
            .when(!says, |row| row.justify_end())
            .when(says, |row| {
                row.child(
                    foot::side(&colours, "answer-foot").child(
                        foot::words().child(
                            div()
                                .debug_selector(|| "answer-said".to_string())
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .text_size(px(META_SIZE))
                                .text_color(quiet)
                                .child(said),
                        ),
                    ),
                )
            })
            .children(keys)
            .into_any_element()
    }
}

/// Who answers, as the AI Chat window's titlebar names them: the service, then the model.
fn who_answers(ready: &flashrail_core::commands::ai::Ready) -> String {
    if !ready.ready {
        String::new()
    } else if ready.model.is_empty() {
        ready.name.clone()
    } else {
        format!("{} \u{b7} {}", ready.name, ready.model)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(asking: bool, answering: bool, typed: bool, answered: bool) -> Moment {
        Moment {
            asking,
            answering,
            typed,
            answered,
        }
    }

    #[test]
    fn a_card_up_takes_enter_and_escape_and_the_foot_leaves_them_to_it() {
        let now = at(true, true, true, true);
        assert_eq!(enter_does(now), Some(Offer::Allow));
        assert_eq!(escape_does(now), Offer::NotNow);
        assert_eq!(ctrl_enter_does(now), None);
        assert_eq!(offers(now), []);
    }

    #[test]
    fn while_the_answer_arrives_only_escape_does_anything_and_it_stops() {
        for typed in [false, true] {
            let now = at(false, true, typed, false);
            assert_eq!(enter_does(now), None);
            assert_eq!(escape_does(now), Offer::Stop);
            assert_eq!(offers(now), [Offer::Stop]);
        }
    }

    #[test]
    fn once_answered_enter_copies_and_with_words_typed_it_asks_them() {
        let done = at(false, false, false, true);
        assert_eq!(offers(done), [Offer::Copy, Offer::Continue, Offer::Back]);
        let typing = at(false, false, true, true);
        assert_eq!(enter_does(typing), Some(Offer::Ask));
        assert_eq!(escape_does(typing), Offer::Clear);
        assert_eq!(offers(typing), [Offer::Ask, Offer::Continue]);
    }

    #[test]
    fn nothing_to_copy_offers_no_copy() {
        let failed = at(false, false, false, false);
        assert_eq!(enter_does(failed), None);
        assert_eq!(offers(failed), [Offer::Continue, Offer::Back]);
        assert_eq!(why_not(failed), "There is no answer to copy yet.");
    }
}
