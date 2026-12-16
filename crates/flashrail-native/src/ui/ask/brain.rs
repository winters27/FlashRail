//! Backend contract for the standalone AI Chat window (`CoreAskBrain` + `FakeAskBrain`).
//!
//! Every `flashrail-core` async and blocking call runs on the core runtime
//! through `Core::run` / `spawn_blocking`, never on GPUI's UI thread.

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use flashrail_core::ai::approval::Asking;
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
}

/// In-memory test & screenshot double for [`AskBrain`].
pub struct FakeAskBrain {
    pub ready: Mutex<Ready>,
    pub turns: Mutex<Vec<Turn>>,
    pub spent: Mutex<Spent>,
    pub conversations: Mutex<Vec<Summary>>,
    pub outstanding: Mutex<Option<Asking>>,
    pub open_url_result: Mutex<Result<(), String>>,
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
}
