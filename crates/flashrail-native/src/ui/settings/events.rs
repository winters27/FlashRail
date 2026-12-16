//! Window-scoped bus subscriptions for the Settings window.
//!
//! Settings is created on demand and destroyed on close: its subscriptions live
//! strictly for the lifetime of an open Settings window and are dropped on
//! close so idle memory and bus fan-out return to zero.

use std::sync::{Arc, Mutex};

use flashrail_core::ai::catalog::AiCatalogChanged;
use flashrail_core::ai::chat::AiDone;
use flashrail_core::bus::{Bus, Event, Subscription};
use flashrail_core::commands::extension_updates::ExtensionUpdatesChanged;
use flashrail_core::commands::settings::PreferencesChanged;
use flashrail_core::commands::system::VoiceDownload;
use flashrail_core::dictation::models::DictationSetup;
use flashrail_core::session::SystemSettingChanged;
use flashrail_core::status::StatusChanged;
use flashrail_core::update::UpdateChanged;
use flashrail_core::RegistryUpdated;

/// The latest value of one event, until taken.
struct Slot<E: Event>(Mutex<Option<E::Payload>>);

impl<E: Event> Default for Slot<E> {
    fn default() -> Self {
        Slot(Mutex::new(None))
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

/// What changed since the last [`SettingsEvents::take`].
#[derive(Default)]
pub struct SettingsChanges {
    pub preferences: Option<<PreferencesChanged as Event>::Payload>,
    pub status: Option<<StatusChanged as Event>::Payload>,
    pub update: Option<<UpdateChanged as Event>::Payload>,
    pub extension_updates: Option<<ExtensionUpdatesChanged as Event>::Payload>,
    pub registry: Option<<RegistryUpdated as Event>::Payload>,
    pub dictation_setup: Option<<DictationSetup as Event>::Payload>,
    pub voice_download: Option<<VoiceDownload as Event>::Payload>,
    pub system_settings: Option<<SystemSettingChanged as Event>::Payload>,
    pub ai_catalog: Option<<AiCatalogChanged as Event>::Payload>,
    pub ai_done: Option<<AiDone as Event>::Payload>,
}

impl SettingsChanges {
    pub fn is_empty(&self) -> bool {
        self.preferences.is_none()
            && self.status.is_none()
            && self.update.is_none()
            && self.extension_updates.is_none()
            && self.registry.is_none()
            && self.dictation_setup.is_none()
            && self.voice_download.is_none()
            && self.system_settings.is_none()
            && self.ai_catalog.is_none()
            && self.ai_done.is_none()
    }
}

/// The names of the events [`SettingsEvents::subscribe`] listens to.
pub const SUBSCRIBED: [&str; 10] = [
    PreferencesChanged::NAME,
    StatusChanged::NAME,
    UpdateChanged::NAME,
    ExtensionUpdatesChanged::NAME,
    RegistryUpdated::NAME,
    DictationSetup::NAME,
    VoiceDownload::NAME,
    SystemSettingChanged::NAME,
    AiCatalogChanged::NAME,
    AiDone::NAME,
];

/// Window-scoped subscriptions for an open Settings window.
pub struct SettingsEvents {
    preferences: Slot<PreferencesChanged>,
    status: Slot<StatusChanged>,
    update: Slot<UpdateChanged>,
    extension_updates: Slot<ExtensionUpdatesChanged>,
    registry: Slot<RegistryUpdated>,
    dictation_setup: Slot<DictationSetup>,
    voice_download: Slot<VoiceDownload>,
    system_settings: Slot<SystemSettingChanged>,
    ai_catalog: Slot<AiCatalogChanged>,
    ai_done: Slot<AiDone>,
    wake: async_channel::Sender<()>,
    woken: async_channel::Receiver<()>,
    subscriptions: Mutex<Vec<Subscription>>,
}

impl SettingsEvents {
    /// Subscribes to every change event Settings observes. Dropping the last
    /// `Arc` or calling [`Self::unsubscribe`] releases all bus subscriptions.
    pub fn subscribe(bus: &Bus) -> Arc<SettingsEvents> {
        let (wake, woken) = async_channel::bounded(1);
        let events = Arc::new(SettingsEvents {
            preferences: Slot::default(),
            status: Slot::default(),
            update: Slot::default(),
            extension_updates: Slot::default(),
            registry: Slot::default(),
            dictation_setup: Slot::default(),
            voice_download: Slot::default(),
            system_settings: Slot::default(),
            ai_catalog: Slot::default(),
            ai_done: Slot::default(),
            wake,
            woken,
            subscriptions: Mutex::new(Vec::new()),
        });
        let subs = vec![
            follow::<PreferencesChanged>(bus, &events, |e| &e.preferences),
            follow::<StatusChanged>(bus, &events, |e| &e.status),
            follow::<UpdateChanged>(bus, &events, |e| &e.update),
            follow::<ExtensionUpdatesChanged>(bus, &events, |e| &e.extension_updates),
            follow::<RegistryUpdated>(bus, &events, |e| &e.registry),
            follow::<DictationSetup>(bus, &events, |e| &e.dictation_setup),
            follow::<VoiceDownload>(bus, &events, |e| &e.voice_download),
            follow::<SystemSettingChanged>(bus, &events, |e| &e.system_settings),
            follow::<AiCatalogChanged>(bus, &events, |e| &e.ai_catalog),
            follow::<AiDone>(bus, &events, |e| &e.ai_done),
        ];
        *events
            .subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = subs;
        events
    }

    /// Waits until something changed since the last wait. Returns `false` once
    /// unsubscribed.
    pub async fn changed(&self) -> bool {
        self.woken.recv().await.is_ok()
    }

    /// Whether a wake is pending.
    pub fn pending(&self) -> bool {
        !self.woken.is_empty()
    }

    /// Takes the newest value of everything that changed.
    pub fn take(&self) -> SettingsChanges {
        SettingsChanges {
            preferences: self.preferences.take(),
            status: self.status.take(),
            update: self.update.take(),
            extension_updates: self.extension_updates.take(),
            registry: self.registry.take(),
            dictation_setup: self.dictation_setup.take(),
            voice_download: self.voice_download.take(),
            system_settings: self.system_settings.take(),
            ai_catalog: self.ai_catalog.take(),
            ai_done: self.ai_done.take(),
        }
    }

    /// Drops every subscription and wakes any pending wait so the task exits.
    pub fn unsubscribe(&self) {
        self.subscriptions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        self.wake.close();
    }
}

fn follow<E: Event>(
    bus: &Bus,
    events: &Arc<SettingsEvents>,
    slot: fn(&SettingsEvents) -> &Slot<E>,
) -> Subscription {
    let weak = Arc::downgrade(events);
    bus.subscribe::<E>(move |payload| {
        if let Some(events) = weak.upgrade() {
            slot(&events).put(payload);
            let _ = events.wake.try_send(());
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_subscriptions_are_all_listed_changes_and_zero_intents() {
        let text = include_str!("../../../../../scripts/events.json");
        let listed: serde_json::Value = serde_json::from_str(text).expect("events.json parses");
        let intents: Vec<&str> = listed["intents"]
            .as_array()
            .expect("intents")
            .iter()
            .filter_map(|one| one["name"].as_str())
            .collect();
        let changes: Vec<&str> = listed["events"]
            .as_array()
            .expect("events")
            .iter()
            .filter_map(|one| one["name"].as_str())
            .collect();

        for name in SUBSCRIBED {
            assert!(!intents.contains(&name), "{name} is an intent");
            assert!(
                changes.contains(&name),
                "{name} is not listed in scripts/events.json"
            );
        }
    }

    #[test]
    fn unsubscribe_releases_all_bus_subscribers_and_stops_writes() {
        let bus = Bus::new();
        let events = SettingsEvents::subscribe(&bus);
        assert_eq!(bus.subscribers::<StatusChanged>(), 1);
        assert_eq!(bus.subscribers::<PreferencesChanged>(), 1);

        bus.publish::<RegistryUpdated>(42);
        assert!(events.pending());
        let changes = events.take();
        assert_eq!(changes.registry, Some(42));
        assert!(events.take().is_empty());

        events.unsubscribe();
        assert_eq!(bus.subscribers::<StatusChanged>(), 0);
        assert_eq!(bus.subscribers::<PreferencesChanged>(), 0);
        bus.publish::<RegistryUpdated>(99);
        assert!(events.take().is_empty());
    }
}
