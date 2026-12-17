//! Backend contract for the standalone AI Chat window (`CoreAskBrain` + `FakeAskBrain`).
//!
//! Every `flashrail-core` async and blocking call runs on the core runtime
//! through `Core::run` / `spawn_blocking`, never on GPUI's UI thread.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use flashrail_core::ai::approval::Asking;
use flashrail_core::ai::catalog::{Choices, KeyCheck, Service, Spending, Surface};
use flashrail_core::ai::chat::{Spent, Summary, Turn};
use flashrail_core::ai::openai::Attached;
use flashrail_core::bus::Bus;
use flashrail_core::commands::ai::Ready;
use flashrail_core::core::Core;

use crate::ui::ask::events::AskEvents;

pub type Answer<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

const STOPPING: &str = "FlashRail is stopping";

/// Everything [`super::AskView`] asks of the core AI subsystem.
pub trait AskBrain: Send + Sync + 'static {
    fn ai_ready(&self) -> Answer<Result<Ready, String>>;
    fn ai_transcript(&self) -> Answer<Vec<Turn>>;
    fn ai_spent(&self) -> Answer<Spent>;
    fn ai_conversations(&self) -> Answer<Vec<Summary>>;
    fn ai_ask(&self, question: String, attachments: Vec<Attached>) -> Answer<Result<String, String>>;
    fn ai_follow_up(
        &self,
        question: String,
        attachments: Vec<Attached>,
    ) -> Answer<Result<String, String>>;
    fn ai_stop(&self);
    fn ai_new(&self) -> Answer<()>;
    fn ai_resume(&self, id: String) -> Answer<Result<(Vec<Turn>, Spent), String>>;
    fn ai_forget(&self, id: String) -> Answer<Vec<Summary>>;
    fn ai_decide(&self, id: String, allowed: bool);
    fn ai_outstanding(&self) -> Answer<Option<Asking>>;
    fn ai_refuse_pending(&self);
    fn ai_attach(&self, path: String) -> Answer<Result<Attached, String>>;
    fn open_settings(&self, section: Option<String>);
    fn open_url(&self, url: String) -> Answer<Result<(), String>>;
    /// The AI stream and approval cards from now on, for a view that hears them itself (the
    /// launcher's answer); `None` where there is no stream to hear.
    fn subscribe(&self) -> Option<Arc<AskEvents>>;
    /// Who answers `conversation` from now on; with none, the default for new chats.
    fn ai_switch(
        &self,
        conversation: Option<String>,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>>;
    /// Who answers `conversation` from now on, from a banner's Fix; never the default.
    fn ai_fix(
        &self,
        conversation: String,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>>;
    /// What the model picker offers for `conversation`, or for new chats.
    fn ai_choices(&self, conversation: Option<String>) -> Answer<Choices>;
    /// What AI Chat has cost this month and in all.
    fn ai_spending(&self) -> Answer<Spending>;
    /// Checks a key and saves it when its service accepts it: first, in place of a refused only
    /// key, or beside the service's keys.
    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
    /// Moves the key just added (`new_id`) into `old_id`'s place; answers what to say.
    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>>;
    /// Saves a key without checking it.
    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck>;
    /// Checks each key in `text` in turn and saves those their services accept.
    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>>;
    /// Stops the key check running.
    fn ai_cancel_key_check(&self);
    /// A surface that shows models opened.
    fn ai_surface_opened(&self, surface: Surface);
    /// The model new chats and Quick AI use; answers "New chats now use <model>."
    fn ai_set_default(&self, provider: String, model: String) -> Answer<Result<String, String>>;
}

/// Real implementation backed by `&'static Core`.
pub struct CoreAskBrain(pub &'static Core);

impl AskBrain for CoreAskBrain {
    fn ai_ready(&self) -> Answer<Result<Ready, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_ready(core));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_transcript(&self) -> Answer<Vec<Turn>> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::ai::ai_transcript(core) });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_spent(&self) -> Answer<Spent> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::ai::ai_spent(core) });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_conversations(&self) -> Answer<Vec<Summary>> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::ai::ai_conversations(core).await });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_ask(&self, question: String, attachments: Vec<Attached>) -> Answer<Result<String, String>> {
        let core = self.0;
        let att = (!attachments.is_empty()).then_some(attachments);
        let work = core.run(flashrail_core::commands::ai::ai_ask(core, question, att));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_follow_up(
        &self,
        question: String,
        attachments: Vec<Attached>,
    ) -> Answer<Result<String, String>> {
        let core = self.0;
        let att = (!attachments.is_empty()).then_some(attachments);
        let work = core.run(flashrail_core::commands::ai::ai_follow_up(
            core, question, att,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_stop(&self) {
        let core = self.0;
        drop(core.run(async move {
            flashrail_core::commands::ai::ai_stop(core);
        }));
    }

    fn ai_new(&self) -> Answer<()> {
        let core = self.0;
        let work = core.run(async move {
            flashrail_core::commands::ai::ai_new(core);
        });
        Box::pin(async move {
            let _ = work.await;
        })
    }

    fn ai_resume(&self, id: String) -> Answer<Result<(Vec<Turn>, Spent), String>> {
        let core = self.0;
        let work = core.run(async move {
            let turns = flashrail_core::commands::ai::ai_resume(core, id)?;
            let spent = flashrail_core::commands::ai::ai_spent(core);
            Ok((turns, spent))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_forget(&self, id: String) -> Answer<Vec<Summary>> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::ai::ai_forget(core, id).await });
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_decide(&self, id: String, allowed: bool) {
        let core = self.0;
        drop(core.run(async move {
            flashrail_core::commands::ai::ai_decide(core, id, allowed);
        }));
    }

    fn ai_outstanding(&self) -> Answer<Option<Asking>> {
        let core = self.0;
        let work = core.run(async move { flashrail_core::commands::ai::ai_outstanding(core) });
        Box::pin(async move { work.await.ok().flatten().flatten() })
    }

    fn ai_refuse_pending(&self) {
        let core = self.0;
        drop(core.run(async move {
            flashrail_core::commands::ai::ai_refuse_pending(core);
        }));
    }

    fn ai_attach(&self, path: String) -> Answer<Result<Attached, String>> {
        let core = self.0;
        let work = core.run(async move {
            core.threads
                .handle()
                .spawn_blocking(move || flashrail_core::commands::ai::ai_attach(path))
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
        });
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn open_settings(&self, section: Option<String>) {
        let core = self.0;
        drop(core.run(async move {
            if let Err(why) = flashrail_core::commands::settings::open_settings(core, section).await
            {
                flashrail_core::say!("settings did not open from AI Chat: {why}");
            }
        }));
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::extensions::open_safe_url(
            core, url,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn subscribe(&self) -> Option<Arc<AskEvents>> {
        Some(AskEvents::subscribe(&self.0.bus))
    }

    fn ai_switch(
        &self,
        conversation: Option<String>,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_switch(
            core,
            conversation,
            provider,
            model,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_fix(
        &self,
        conversation: String,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_fix(
            core,
            conversation,
            provider,
            model,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_choices(&self, conversation: Option<String>) -> Answer<Choices> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_choices(core, conversation));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_spending(&self) -> Answer<Spending> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_spending(core));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_default() })
    }

    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_key(core, text, service));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_replace_key(core, new_id, old_id));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }

    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_key_unchecked(
            core, text, service,
        ));
        Box::pin(async move { work.await.ok().flatten().unwrap_or_else(stopped_check) })
    }

    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_add_keys(core, text));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| vec![stopped_check()])
        })
    }

    fn ai_cancel_key_check(&self) {
        flashrail_core::commands::ai::ai_cancel_key_check(self.0);
    }

    fn ai_surface_opened(&self, surface: Surface) {
        let core = self.0;
        drop(core.run(async move {
            flashrail_core::commands::ai::ai_surface_opened(core, surface);
        }));
    }

    fn ai_set_default(&self, provider: String, model: String) -> Answer<Result<String, String>> {
        let core = self.0;
        let work = core.run(flashrail_core::commands::ai::ai_set_default(
            core, provider, model,
        ));
        Box::pin(async move {
            work.await
                .ok()
                .flatten()
                .unwrap_or_else(|| Err(STOPPING.to_string()))
        })
    }
}

fn stopped_check() -> KeyCheck {
    KeyCheck {
        words: STOPPING.to_string(),
        ..KeyCheck::default()
    }
}

/// Recorded call observed by [`FakeAskBrain`] in unit/view tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskCall {
    Ask(String),
    FollowUp(String),
    Stop,
    New,
    Resume(String),
    Forget(String),
    Decide(String, bool),
    RefusePending,
    OpenSettings(Option<String>),
    OpenUrl(String),
    Switch(Option<String>, String, String),
    Fix(String, String, String),
    Choices(Option<String>),
    Spending,
    AddKey(String, Option<Service>),
    AddKeyUnchecked(String, Option<Service>),
    AddKeys(String),
    ReplaceKey(String, String),
    CancelKeyCheck,
    SurfaceOpened(Surface),
    SetDefault(String, String),
}

/// In-memory test & screenshot double for [`AskBrain`].
pub struct FakeAskBrain {
    pub ready: Mutex<Ready>,
    pub turns: Mutex<Vec<Turn>>,
    pub spent: Mutex<Spent>,
    pub conversations: Mutex<Vec<Summary>>,
    pub outstanding: Mutex<Option<Asking>>,
    pub open_url_result: Mutex<Result<(), String>>,
    pub choices: Mutex<Choices>,
    pub spending: Mutex<Spending>,
    /// What a key check answers.
    pub key_check: Mutex<KeyCheck>,
    /// What a check of several keys answers.
    pub key_checks: Mutex<Vec<KeyCheck>>,
    /// While set, a key check waits until a message arrives on it or it closes.
    pub key_check_held: Mutex<Option<async_channel::Receiver<()>>>,
    /// What Replace … instead answers.
    pub replace_answer: Mutex<Result<String, String>>,
    /// What setting the default answers; empty answers `words::new_chats_now_use(model)`.
    pub default_answer: Mutex<Option<Result<String, String>>>,
    pub calls: Mutex<Vec<AskCall>>,
    /// Where a case publishes the AI stream a subscribed view hears, as the core's bus does.
    pub bus: Bus,
}

impl Default for FakeAskBrain {
    fn default() -> Self {
        Self {
            ready: Mutex::new(Ready {
                ready: true,
                id: "openai".into(),
                name: "OpenAI".into(),
                model: "gpt-5.2".into(),
                kind: "key".into(),
                price: None,
                why_not: String::new(),
                ..Default::default()
            }),
            turns: Mutex::new(Vec::new()),
            spent: Mutex::new(Spent::default()),
            conversations: Mutex::new(Vec::new()),
            outstanding: Mutex::new(None),
            open_url_result: Mutex::new(Ok(())),
            choices: Mutex::new(Choices::default()),
            spending: Mutex::new(Spending::default()),
            key_check: Mutex::new(KeyCheck::default()),
            key_checks: Mutex::new(Vec::new()),
            key_check_held: Mutex::new(None),
            replace_answer: Mutex::new(Ok(String::new())),
            default_answer: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
            bus: Bus::new(),
        }
    }
}

impl FakeAskBrain {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn calls(&self) -> Vec<AskCall> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    fn record(&self, call: AskCall) {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(call);
    }

    fn checked(&self) -> Answer<KeyCheck> {
        let check = self
            .key_check
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let held = self
            .key_check_held
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(async move {
            if let Some(held) = held {
                let _ = held.recv().await;
            }
            check
        })
    }
}

impl AskBrain for FakeAskBrain {
    fn ai_ready(&self) -> Answer<Result<Ready, String>> {
        let r = self.ready.lock().unwrap_or_else(|p| p.into_inner());
        let cloned = Ready {
            ready: r.ready,
            id: r.id.clone(),
            name: r.name.clone(),
            model: r.model.clone(),
            kind: r.kind.clone(),
            price: r.price,
            why_not: r.why_not.clone(),
            standing: r.standing.clone(),
            key: r.key.clone(),
        };
        Box::pin(std::future::ready(Ok(cloned)))
    }

    fn ai_transcript(&self) -> Answer<Vec<Turn>> {
        let t = self.turns.lock().unwrap_or_else(|p| p.into_inner()).clone();
        Box::pin(std::future::ready(t))
    }

    fn ai_spent(&self) -> Answer<Spent> {
        let s = *self.spent.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(s))
    }

    fn ai_conversations(&self) -> Answer<Vec<Summary>> {
        let c = self
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(c))
    }

    fn ai_ask(&self, question: String, _attachments: Vec<Attached>) -> Answer<Result<String, String>> {
        self.record(AskCall::Ask(question));
        Box::pin(std::future::ready(Ok(String::new())))
    }

    fn ai_follow_up(
        &self,
        question: String,
        _attachments: Vec<Attached>,
    ) -> Answer<Result<String, String>> {
        self.record(AskCall::FollowUp(question));
        Box::pin(std::future::ready(Ok(String::new())))
    }

    fn ai_stop(&self) {
        self.record(AskCall::Stop);
    }

    fn ai_new(&self) -> Answer<()> {
        self.record(AskCall::New);
        self.turns.lock().unwrap_or_else(|p| p.into_inner()).clear();
        Box::pin(std::future::ready(()))
    }

    fn ai_resume(&self, id: String) -> Answer<Result<(Vec<Turn>, Spent), String>> {
        for summary in self
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter_mut()
        {
            summary.open = summary.id == id;
        }
        self.record(AskCall::Resume(id));
        let turns = self.turns.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let spent = *self.spent.lock().unwrap_or_else(|p| p.into_inner());
        Box::pin(std::future::ready(Ok((turns, spent))))
    }

    fn ai_forget(&self, id: String) -> Answer<Vec<Summary>> {
        self.record(AskCall::Forget(id.clone()));
        let mut list = self
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        list.retain(|s| s.id != id);
        Box::pin(std::future::ready(list.clone()))
    }

    fn ai_decide(&self, id: String, allowed: bool) {
        self.record(AskCall::Decide(id, allowed));
        *self.outstanding.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn ai_outstanding(&self) -> Answer<Option<Asking>> {
        let card = self
            .outstanding
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(card))
    }

    fn ai_refuse_pending(&self) {
        self.record(AskCall::RefusePending);
        *self.outstanding.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn ai_attach(&self, path: String) -> Answer<Result<Attached, String>> {
        Box::pin(std::future::ready(Ok(Attached {
            name: path,
            kind: "text".into(),
            body: String::new(),
            bytes: 0,
        })))
    }

    fn open_settings(&self, section: Option<String>) {
        self.record(AskCall::OpenSettings(section));
    }

    fn open_url(&self, url: String) -> Answer<Result<(), String>> {
        self.record(AskCall::OpenUrl(url));
        let res = self
            .open_url_result
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(res))
    }

    fn subscribe(&self) -> Option<Arc<AskEvents>> {
        Some(AskEvents::subscribe(&self.bus))
    }

    fn ai_switch(
        &self,
        conversation: Option<String>,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>> {
        self.record(AskCall::Switch(conversation, provider, model));
        let list = self
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(list)))
    }

    fn ai_fix(
        &self,
        conversation: String,
        provider: String,
        model: String,
    ) -> Answer<Result<Vec<Summary>, String>> {
        self.record(AskCall::Fix(conversation, provider, model));
        let list = self
            .conversations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(Ok(list)))
    }

    fn ai_choices(&self, conversation: Option<String>) -> Answer<Choices> {
        self.record(AskCall::Choices(conversation));
        let choices = self
            .choices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(choices))
    }

    fn ai_spending(&self) -> Answer<Spending> {
        self.record(AskCall::Spending);
        let spending = self
            .spending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(spending))
    }

    fn ai_add_key(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        self.record(AskCall::AddKey(text, service));
        self.checked()
    }

    fn ai_replace_key(&self, new_id: String, old_id: String) -> Answer<Result<String, String>> {
        self.record(AskCall::ReplaceKey(new_id, old_id));
        let answer = self
            .replace_answer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(answer))
    }

    fn ai_add_key_unchecked(&self, text: String, service: Option<Service>) -> Answer<KeyCheck> {
        self.record(AskCall::AddKeyUnchecked(text, service));
        self.checked()
    }

    fn ai_add_keys(&self, text: String) -> Answer<Vec<KeyCheck>> {
        self.record(AskCall::AddKeys(text));
        let checks = self
            .key_checks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        Box::pin(std::future::ready(checks))
    }

    fn ai_cancel_key_check(&self) {
        self.record(AskCall::CancelKeyCheck);
    }

    fn ai_surface_opened(&self, surface: Surface) {
        self.record(AskCall::SurfaceOpened(surface));
    }

    fn ai_set_default(&self, provider: String, model: String) -> Answer<Result<String, String>> {
        let answer = self
            .default_answer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .unwrap_or_else(|| Ok(flashrail_core::ai::catalog::words::new_chats_now_use(&model)));
        self.record(AskCall::SetDefault(provider, model));
        Box::pin(std::future::ready(answer))
    }
}
