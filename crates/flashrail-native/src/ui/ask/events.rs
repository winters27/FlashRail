//! Lossless ordered bus subscription for the standalone AI Chat window.
//!
//! Unlike the launcher's overwrite-only `Slot<E>`, AI streaming tokens, thinking
//! deltas, tool steps, completion tallies, errors, and approval cards must NEVER
//! overwrite one another: every chunk is appended to a single ordered `VecDeque`
//! protected by a short lock, preserving exact `Thinking -> Using -> Used -> Said
//! -> Done` interleaving, with a single bounded(1) wake channel.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::ai::catalog::AiCatalogChanged;
use flashrail_core::ai::chat::{
    AiDone, AiFailed, AiNoted, AiSaid, AiThinking, AiThought, AiTurn, AiUsed, AiUsing, Finished,
    Noted, Step, Thought, TurnBegun, Used,
};
use flashrail_core::bus::{Bus, Event, Subscription};
use flashrail_core::commands::settings::PreferencesChanged;
use flashrail_core::session::SystemSettingChanged;

/// Defensive cap on queued streaming events if a window stops draining.
const MAX_QUEUED_EVENTS: usize = 16_384;

/// One ordered AI streaming or approval event from the core bus.
#[derive(Debug, Clone, PartialEq)]
pub enum AskStreamEvent {
    Turn(TurnBegun),
    Said(String),
    Thinking(String),
    Thought(Thought),
    Noted(Noted),
    Using(Step),
    Used(Used),
    Done(Finished),
    Failed(String),
    Asking(Option<Asking>),
}

/// Everything that changed for the AI Chat window since the last [`AskEvents::take`].
#[derive(Default)]
pub struct AskChanges {
    pub stream: Vec<AskStreamEvent>,
    pub preferences: Option<<PreferencesChanged as Event>::Payload>,
    pub system_settings: Option<<SystemSettingChanged as Event>::Payload>,
    pub catalog: Option<<AiCatalogChanged as Event>::Payload>,
}

impl AskChanges {
    pub fn is_empty(&self) -> bool {
        self.stream.is_empty()
            && self.preferences.is_none()
            && self.system_settings.is_none()
            && self.catalog.is_none()
    }
}

struct Slot<E: Event>(Mutex<Option<E::Payload>>);

impl<E: Event> Default for Slot<E> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<E: Event> Slot<E> {
    fn put(&self, payload: &E::Payload) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(payload.clone());
    }

    fn take(&self) -> Option<E::Payload> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

/// Window-scoped bus subscriptions for [`super::AskView`].
pub struct AskEvents {
    stream: Mutex<VecDeque<AskStreamEvent>>,
    preferences: Slot<PreferencesChanged>,
    system_settings: Slot<SystemSettingChanged>,
    catalog: Slot<AiCatalogChanged>,
    wake: async_channel::Sender<()>,
    woken: async_channel::Receiver<()>,
    subscriptions: Mutex<Vec<Subscription>>,
}

impl AskEvents {
    /// Subscribes to all 7 AI streaming/approval events plus preferences, system
    /// settings and the AI catalog. Must be called BEFORE constructing [`super::AskView`]
    /// so no `AiAsking` or token event is missed in the open gap.
    pub fn subscribe(bus: &Bus) -> Arc<Self> {
        let (wake, woken) = async_channel::bounded(1);
        let events = Arc::new(Self {
            stream: Mutex::new(VecDeque::new()),
            preferences: Slot::default(),
            system_settings: Slot::default(),
            catalog: Slot::default(),
            wake,
            woken,
            subscriptions: Mutex::new(Vec::new()),
        });

        let push = |ev: &Arc<Self>, item: AskStreamEvent| {
            {
                let mut q = ev.stream.lock().unwrap_or_else(|p| p.into_inner());
                if q.len() >= MAX_QUEUED_EVENTS {
                    q.pop_front();
                }
                q.push_back(item);
            }
            let _ = ev.wake.try_send(());
        };

        let s_turn = {
            let ev = events.clone();
            bus.subscribe::<AiTurn>(move |p| push(&ev, AskStreamEvent::Turn(p.clone())))
        };
        let s_said = {
            let ev = events.clone();
            bus.subscribe::<AiSaid>(move |p| push(&ev, AskStreamEvent::Said(p.clone())))
        };
        let s_think = {
            let ev = events.clone();
            bus.subscribe::<AiThinking>(move |p| push(&ev, AskStreamEvent::Thinking(p.clone())))
        };
        let s_thought = {
            let ev = events.clone();
            bus.subscribe::<AiThought>(move |p| push(&ev, AskStreamEvent::Thought(*p)))
        };
        let s_noted = {
            let ev = events.clone();
            bus.subscribe::<AiNoted>(move |p| push(&ev, AskStreamEvent::Noted(p.clone())))
        };
        let s_using = {
            let ev = events.clone();
            bus.subscribe::<AiUsing>(move |p| push(&ev, AskStreamEvent::Using(p.clone())))
        };
        let s_used = {
            let ev = events.clone();
            bus.subscribe::<AiUsed>(move |p| push(&ev, AskStreamEvent::Used(p.clone())))
        };
        let s_done = {
            let ev = events.clone();
            bus.subscribe::<AiDone>(move |p| push(&ev, AskStreamEvent::Done(p.clone())))
        };
        let s_failed = {
            let ev = events.clone();
            bus.subscribe::<AiFailed>(move |p| push(&ev, AskStreamEvent::Failed(p.clone())))
        };
        let s_asking = {
            let ev = events.clone();
            bus.subscribe::<AiAsking>(move |p| push(&ev, AskStreamEvent::Asking(p.clone())))
        };
        let s_prefs = {
            let ev = events.clone();
            bus.subscribe::<PreferencesChanged>(move |p| {
                ev.preferences.put(p);
                let _ = ev.wake.try_send(());
            })
        };
        let s_sys = {
            let ev = events.clone();
            bus.subscribe::<SystemSettingChanged>(move |p| {
                ev.system_settings.put(p);
                let _ = ev.wake.try_send(());
            })
        };
        let s_catalog = {
            let ev = events.clone();
            bus.subscribe::<AiCatalogChanged>(move |p| {
                ev.catalog.put(p);
                let _ = ev.wake.try_send(());
            })
        };

        *events
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = vec![
            s_turn, s_said, s_think, s_thought, s_noted, s_using, s_used, s_done, s_failed,
            s_asking, s_prefs, s_sys, s_catalog,
        ];

        events
    }

    /// Waits until at least one event has arrived. Returns `false` after [`Self::unsubscribe`].
    pub async fn changed(&self) -> bool {
        self.woken.recv().await.is_ok()
    }

    /// Drains all queued streaming events in exact arrival order plus coalesced slots.
    pub fn take(&self) -> AskChanges {
        let stream: Vec<AskStreamEvent> = self
            .stream
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .drain(..)
            .collect();
        AskChanges {
            stream,
            preferences: self.preferences.take(),
            system_settings: self.system_settings.take(),
            catalog: self.catalog.take(),
        }
    }

    /// Drops any queued streaming events without touching coalesced preference slots.
    pub fn clear_stream(&self) {
        self.stream
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }

    /// Drops every bus subscription and closes the wake channel immediately.
    pub fn unsubscribe(&self) {
        self.subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.wake.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_exact_interleaving_order_without_dropping_tokens() {
        let bus = Bus::new();
        let events = AskEvents::subscribe(&bus);

        bus.publish::<AiThinking>("step 1 ".into());
        bus.publish::<AiThinking>("step 2".into());
        bus.publish::<AiUsing>(Step {
            id: "c1".into(),
            tool: "read_file".into(),
            subject: "notes.md".into(),
        });
        bus.publish::<AiUsed>(Used {
            id: "c1".into(),
            ok: true,
        });
        bus.publish::<AiSaid>("Hello".into());
        bus.publish::<AiSaid>(" world!".into());
        bus.publish::<AiDone>(Finished::default());

        let changes = events.take();
        assert_eq!(changes.stream.len(), 7);
        assert_eq!(
            changes.stream[0],
            AskStreamEvent::Thinking("step 1 ".into())
        );
        assert_eq!(
            changes.stream[1],
            AskStreamEvent::Thinking("step 2".into())
        );
        assert!(matches!(changes.stream[2], AskStreamEvent::Using(_)));
        assert!(matches!(changes.stream[3], AskStreamEvent::Used(_)));
        assert_eq!(changes.stream[4], AskStreamEvent::Said("Hello".into()));
        assert_eq!(changes.stream[5], AskStreamEvent::Said(" world!".into()));
        assert!(matches!(changes.stream[6], AskStreamEvent::Done(_)));

        assert!(events.take().is_empty());
        events.unsubscribe();
        assert_eq!(bus.subscribers::<AiSaid>(), 0);
        assert_eq!(bus.subscribers::<AiAsking>(), 0);
    }
}
