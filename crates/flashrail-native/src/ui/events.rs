//! The brain's change events the launcher listens to, each kept as its latest value.
//!
//! A subscriber runs on whichever thread published, so it only writes the
//! event's slot and wakes the UI thread. A slot holds the last value and
//! nothing before it, and the wake is one pending signal however many
//! publishes arrive before the UI thread reads them: a flood of changes costs
//! the UI one read, and a UI thread that was busy still gets the newest state.
//!
//! Events published before [`Events::subscribe`] are not replayed. The views
//! read the brain's current state when they are made, then follow these.

use std::sync::{Arc, Mutex};

use flashrail_core::ai::approval::{AiAsking, Asking};
use flashrail_core::bus::{Bus, Event, Subscription};
use flashrail_core::clipboard::monitor::{ClipboardChanged, ClipboardSkipped, Skipped};
use flashrail_core::commands::extension_updates::ExtensionUpdatesChanged;
use flashrail_core::commands::scripts::{Finished as ScriptFinished, ScriptDone};
use flashrail_core::commands::settings::PreferencesChanged;
use flashrail_core::commands::store::StoreInstall;
use flashrail_core::exthost::UiEvent;
use flashrail_core::file_index::FileIndexChanged;
use flashrail_core::host::ExtensionUi;
use flashrail_core::questions::{FrontQuestion, QuestionChanged};
use flashrail_core::session::SystemSettingChanged;
use flashrail_core::update::UpdateChanged;
use flashrail_core::RegistryUpdated;

/// The latest value of one event, until it is taken.
pub struct Slot<E: Event>(Mutex<Option<E::Payload>>);

impl<E: Event> Default for Slot<E> {
    fn default() -> Self {
        Slot(Mutex::new(None))
    }
}

impl<E: Event> Slot<E> {
    fn put(&self, payload: &E::Payload) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(payload.clone());
    }

    /// The newest value since the last take, if any.
    pub fn take(&self) -> Option<E::Payload> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

/// What changed since the last [`Events::take`], each the newest value.
#[derive(Default)]
pub struct Changes {
    pub preferences: Option<<PreferencesChanged as Event>::Payload>,
    pub registry: Option<<RegistryUpdated as Event>::Payload>,
    pub file_index: Option<<FileIndexChanged as Event>::Payload>,
    pub update: Option<<UpdateChanged as Event>::Payload>,
    pub extension_updates: Option<<ExtensionUpdatesChanged as Event>::Payload>,
    pub store_install: Option<<StoreInstall as Event>::Payload>,
    /// The approval card waiting on the person: `Some(None)` means the last one went away.
    pub ai_asking: Option<Option<Asking>>,
    /// Less motion asked for, or the caret's blink changed.
    pub system_settings: Option<<SystemSettingChanged as Event>::Payload>,
    /// The question in front: `Some(None)` means nothing is waiting any more.
    pub question: Option<Option<FrontQuestion>>,
    /// Something new was recorded in the clipboard history.
    pub clipboard_changed: Option<()>,
    /// A copy was declined for looking like a credential.
    pub clipboard_skipped: Option<Skipped>,
    /// Ordered extension UI events (never coalesced so incremental render ops stay lossless).
    pub extension_ui: Vec<UiEvent>,
    /// Ordered script completion events so concurrent or rapid script finishes are never dropped.
    pub script_done: Vec<ScriptFinished>,
}

impl Changes {
    /// Whether nothing changed.
    pub fn is_empty(&self) -> bool {
        self.preferences.is_none()
            && self.registry.is_none()
            && self.file_index.is_none()
            && self.update.is_none()
            && self.extension_updates.is_none()
            && self.store_install.is_none()
            && self.ai_asking.is_none()
            && self.system_settings.is_none()
            && self.question.is_none()
            && self.clipboard_changed.is_none()
            && self.clipboard_skipped.is_none()
            && self.extension_ui.is_empty()
            && self.script_done.is_empty()
    }
}

/// The launcher's subscriptions, their slots and the one wake.
pub struct Events {
    preferences: Slot<PreferencesChanged>,
    registry: Slot<RegistryUpdated>,
    file_index: Slot<FileIndexChanged>,
    update: Slot<UpdateChanged>,
    extension_updates: Slot<ExtensionUpdatesChanged>,
    store_install: Slot<StoreInstall>,
    ai_asking: Slot<AiAsking>,
    system_settings: Slot<SystemSettingChanged>,
    question: Slot<QuestionChanged>,
    clipboard_changed: Slot<ClipboardChanged>,
    clipboard_skipped: Slot<ClipboardSkipped>,
    extension_ui: Mutex<Vec<UiEvent>>,
    script_done: Mutex<Vec<ScriptFinished>>,
    wake: async_channel::Sender<()>,
    woken: async_channel::Receiver<()>,
    subscriptions: Mutex<Vec<Subscription>>,
}

/// The names of the events [`Events::subscribe`] listens to, as the brain publishes them.
pub const SUBSCRIBED: [&str; 13] = [
    PreferencesChanged::NAME,
    RegistryUpdated::NAME,
    FileIndexChanged::NAME,
    UpdateChanged::NAME,
    ExtensionUpdatesChanged::NAME,
    StoreInstall::NAME,
    AiAsking::NAME,
    SystemSettingChanged::NAME,
    QuestionChanged::NAME,
    ClipboardChanged::NAME,
    ClipboardSkipped::NAME,
    ExtensionUi::NAME,
    ScriptDone::NAME,
];

impl Events {
    /// Subscribes to every event the launcher follows. Dropping the last `Arc` unsubscribes.
    pub fn subscribe(bus: &Bus) -> Arc<Events> {
        let (wake, woken) = async_channel::bounded(1);
        let events = Arc::new(Events {
            preferences: Slot::default(),
            registry: Slot::default(),
            file_index: Slot::default(),
            update: Slot::default(),
            extension_updates: Slot::default(),
            store_install: Slot::default(),
            ai_asking: Slot::default(),
            system_settings: Slot::default(),
            question: Slot::default(),
            clipboard_changed: Slot::default(),
            clipboard_skipped: Slot::default(),
            extension_ui: Mutex::new(Vec::new()),
            script_done: Mutex::new(Vec::new()),
            wake,
            woken,
            subscriptions: Mutex::new(Vec::new()),
        });
        let weak_ext = Arc::downgrade(&events);
        let ext_sub = bus.subscribe::<ExtensionUi>(move |payload| {
            if let Some(events) = weak_ext.upgrade() {
                events
                    .extension_ui
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(payload.clone());
                let _ = events.wake.try_send(());
            }
        });
        let weak_script = Arc::downgrade(&events);
        let script_sub = bus.subscribe::<ScriptDone>(move |payload| {
            if let Some(events) = weak_script.upgrade() {
                events
                    .script_done
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(payload.clone());
                let _ = events.wake.try_send(());
            }
        });
        let subscriptions = vec![
            follow::<PreferencesChanged>(bus, &events, |e| &e.preferences),
            follow::<RegistryUpdated>(bus, &events, |e| &e.registry),
            follow::<FileIndexChanged>(bus, &events, |e| &e.file_index),
            follow::<UpdateChanged>(bus, &events, |e| &e.update),
            follow::<ExtensionUpdatesChanged>(bus, &events, |e| &e.extension_updates),
            follow::<StoreInstall>(bus, &events, |e| &e.store_install),
            follow::<AiAsking>(bus, &events, |e| &e.ai_asking),
            follow::<SystemSettingChanged>(bus, &events, |e| &e.system_settings),
            follow::<QuestionChanged>(bus, &events, |e| &e.question),
            follow::<ClipboardChanged>(bus, &events, |e| &e.clipboard_changed),
            follow::<ClipboardSkipped>(bus, &events, |e| &e.clipboard_skipped),
            ext_sub,
            script_sub,
        ];
        *events
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = subscriptions;
        events
    }

    /// Waits until something changed since the last wait. Returns false once nothing can wake it.
    pub async fn changed(&self) -> bool {
        self.woken.recv().await.is_ok()
    }

    /// Whether a wake is waiting to be read.
    pub fn pending(&self) -> bool {
        !self.woken.is_empty()
    }

    /// Takes the newest value of everything that changed.
    pub fn take(&self) -> Changes {
        Changes {
            preferences: self.preferences.take(),
            registry: self.registry.take(),
            file_index: self.file_index.take(),
            update: self.update.take(),
            extension_updates: self.extension_updates.take(),
            store_install: self.store_install.take(),
            ai_asking: self.ai_asking.take(),
            system_settings: self.system_settings.take(),
            question: self.question.take(),
            clipboard_changed: self.clipboard_changed.take(),
            clipboard_skipped: self.clipboard_skipped.take(),
            extension_ui: std::mem::take(
                &mut *self.extension_ui.lock().unwrap_or_else(|p| p.into_inner()),
            ),
            script_done: std::mem::take(
                &mut *self.script_done.lock().unwrap_or_else(|p| p.into_inner()),
            ),
        }
    }

    /// Drops every subscription, so nothing more is written or woken.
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

    /// A thousand publishes from another thread, none read meanwhile, leave
    /// one wake and the last value, and nothing older.
    #[test]
    fn a_flood_leaves_one_wake_and_the_last_value() {
        let bus = Arc::new(Bus::new());
        let events = Events::subscribe(&bus);
        let publisher = bus.clone();
        std::thread::spawn(move || {
            for total in 1..=1000usize {
                publisher.publish::<RegistryUpdated>(total);
            }
        })
        .join()
        .unwrap();
        assert!(events.pending());
        assert!(events.woken.try_recv().is_ok());
        assert!(
            events.woken.try_recv().is_err(),
            "more than one wake for one flood"
        );
        let changes = events.take();
        assert_eq!(changes.registry, Some(1000));
        assert!(changes.preferences.is_none() && changes.ai_asking.is_none());
        assert!(events.take().is_empty(), "a value was handed over twice");
    }

    /// A card going away is a change of its own, not the absence of one.
    #[test]
    fn a_card_that_went_away_is_kept_as_none() {
        let bus = Bus::new();
        let events = Events::subscribe(&bus);
        bus.publish::<AiAsking>(None);
        assert_eq!(events.take().ai_asking, Some(None));
    }

    /// The seven events each reach their own slot, and the system settings are the seventh.
    #[test]
    fn each_of_the_seven_reaches_its_own_slot() {
        use flashrail_core::session::SystemSettings;
        let bus = Bus::new();
        let events = Events::subscribe(&bus);
        let settings = SystemSettings {
            reduce_motion: true,
            caret_blink_ms: None,
            caret_timeout_ms: Some(5_000),
        };
        bus.publish::<SystemSettingChanged>(settings);
        assert!(events.pending(), "the settings woke the launcher");
        let changes = events.take();
        assert_eq!(changes.system_settings, Some(settings));
        assert!(changes.registry.is_none() && changes.update.is_none());
        assert_eq!(SUBSCRIBED.len(), 13);
        assert_eq!(bus.subscribers::<SystemSettingChanged>(), 1);
        events.unsubscribe();
        assert_eq!(bus.subscribers::<SystemSettingChanged>(), 0);
    }

    /// Unsubscribing stops the slots being written and ends the wait.
    #[test]
    fn after_unsubscribe_nothing_is_written() {
        let bus = Bus::new();
        let events = Events::subscribe(&bus);
        assert_eq!(bus.subscribers::<RegistryUpdated>(), 1);
        events.unsubscribe();
        assert_eq!(bus.subscribers::<RegistryUpdated>(), 0);
        bus.publish::<RegistryUpdated>(7);
        assert!(events.take().is_empty());
        assert!(!events.pending());
    }

    #[test]
    fn extension_ui_events_arrive_losslessly_in_fifo_order() {
        let bus = Bus::new();
        let events = Events::subscribe(&bus);
        for i in 0..20 {
            bus.publish::<ExtensionUi>(UiEvent::ShowHud {
                session: "s1".to_string(),
                text: format!("hud-{i}"),
            });
        }
        let changes = events.take();
        assert_eq!(changes.extension_ui.len(), 20);
        for (i, ev) in changes.extension_ui.iter().enumerate() {
            match ev {
                UiEvent::ShowHud { text, .. } => assert_eq!(text, &format!("hud-{i}")),
                other => panic!("unexpected event: {other:?}"),
            }
        }
    }

    #[test]
    fn script_done_events_arrive_losslessly_in_fifo_order() {
        let bus = Bus::new();
        let events = Events::subscribe(&bus);
        for i in 0..5 {
            bus.publish::<ScriptDone>(ScriptFinished {
                job: format!("job{i}"),
                title: format!("Script {i}"),
                stdout: format!("out-{i}"),
                stderr: String::new(),
                code: Some(0),
                ended: flashrail_core::shell::Ended::Finished,
                truncated: false,
                took_ms: i as u64,
            });
        }
        let changes = events.take();
        assert_eq!(changes.script_done.len(), 5);
        for (i, fin) in changes.script_done.iter().enumerate() {
            assert_eq!(fin.job, format!("job{i}"));
            assert_eq!(fin.stdout, format!("out-{i}"));
        }
    }

    /// No name the launcher follows is one the brain keeps for an intent.
    #[test]
    fn no_subscription_is_an_intent() {
        let path =
            std::path::Path::new(env!("FLASHRAIL_WORKSPACE_ROOT")).join("scripts/events.json");
        let text = std::fs::read_to_string(&path).expect("scripts/events.json");
        let listed: serde_json::Value = serde_json::from_str(&text).expect("events.json parses");
        let intents: Vec<&str> = listed["intents"]
            .as_array()
            .expect("an intents list")
            .iter()
            .filter_map(|one| one["name"].as_str())
            .collect();
        assert!(intents.len() >= 4, "read {} intents", intents.len());
        let changes: Vec<&str> = listed["events"]
            .as_array()
            .expect("an events list")
            .iter()
            .filter_map(|one| one["name"].as_str())
            .collect();
        for name in SUBSCRIBED {
            assert!(!intents.contains(&name), "{name} is an intent");
            assert!(
                changes.contains(&name),
                "{name} is not on the brain's list of changes"
            );
        }
    }
}

/// Subscribes `E`, writing `slot` and waking. Holds the events weakly, so the
/// bus never keeps the launcher's state alive.
fn follow<E: Event>(
    bus: &Bus,
    events: &Arc<Events>,
    slot: fn(&Events) -> &Slot<E>,
) -> Subscription {
    let weak = Arc::downgrade(events);
    bus.subscribe::<E>(move |payload| {
        if let Some(events) = weak.upgrade() {
            slot(&events).put(payload);
            // Full means a wake is already pending, which is all a wake needs to say.
            let _ = events.wake.try_send(());
        }
    })
}
