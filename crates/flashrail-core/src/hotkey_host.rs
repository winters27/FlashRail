//! The hotkeys Flashrail registers with Windows: what each one does, and which Windows refused.
//!
//! The keyboard hook takes every bound chord before any registration sees it
//! (`hotkeys.rs`). These registrations are its backstop: while the hook is
//! alive they never fire, so a summon or capture press that reaches one is
//! the evidence the hook has gone, and asks `hooks::check` once the window or
//! the picture is done.
//!
//! All five kinds live here: the summon key, the switcher key, the two
//! capture keys and every key a person bound to an action, each with
//! register, rebind and release, and the id Windows answered with mapped to
//! what the key does.
//!
//! The platform's hotkey calls belong to the UI thread, so each registration
//! is a job on it, and what Windows answered is recorded when the job runs:
//! the id, for the press that names it, and a refusal, for the settings row
//! that set the key. The presses arrive on the platform's events channel,
//! which one registered thread reads; it waits on the channel and costs
//! nothing while no key is pressed.

use std::sync::Mutex;

use crate::bindings::Binding;
use crate::core::Core;
use crate::hotkeys::{Heard, Target};
use crate::platform::{HotkeyId, PlatformEvent};
use crate::threads::Writes;

/// One accelerator Windows took, and what pressing it does.
struct Registration {
    id: HotkeyId,
    accelerator: String,
    target: Target,
}

/// What is registered, and what Windows refused.
#[derive(Default)]
pub struct Host {
    registered: Mutex<Vec<Registration>>,
    /// Accelerators Flashrail asked for and did not get.
    pub conflicts: crate::HotkeyConflicts,
}

impl Host {
    /// What pressing the registration `id` does.
    pub fn target(&self, id: HotkeyId) -> Option<Target> {
        self.registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .find(|one| one.id == id)
            .map(|one| one.target.clone())
    }

    /// The accelerators registered now, in the order they were taken.
    pub fn registered(&self) -> Vec<String> {
        self.registered
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .map(|one| one.accelerator.clone())
            .collect()
    }
}

/// Starts reading the platform's events and registers every key the preferences name.
///
/// Called once, by `Core::start`, with the preferences it started with. Once
/// the summon key's registration has run, the first run's welcome can say what
/// Windows answered.
pub fn start(core: &'static Core, prefs: &crate::preferences::Preferences) {
    serve(core);
    // Every open binding that is a chord. The Windows-key tap is the hook's alone: a lone Windows
    // key cannot be registered, so it has no backstop.
    for chord in prefs.hotkey.open_chords() {
        register(core, chord, Target::Summon);
    }
    // Queued behind the registration, so it runs once Windows has answered.
    core.shell
        .run_on_main(Box::new(move || core.first_run.key_was_asked_for()));
    register(core, &prefs.hotkey.switcher, Target::Switcher);
    register(core, &prefs.hotkey.capture, Target::Capture);
    register(core, &prefs.hotkey.capture_screen, Target::CaptureScreen);
    register(core, &prefs.screenshot.hotkeys.record, Target::Record);
    register(
        core,
        &prefs.screenshot.hotkeys.last_region,
        Target::LastRegion,
    );
    register(core, &prefs.screenshot.hotkeys.text, Target::ReadText);
    register(core, &prefs.screenshot.hotkeys.qr, Target::ReadQr);
    register(
        core,
        &prefs.screenshot.hotkeys.scroll,
        Target::ScrollCapture,
    );
    for binding in &prefs.bindings {
        register(core, &binding.accelerator, Target::Binding(binding.clone()));
    }
}

/// Registers `accelerator` to do `target`, on the UI thread. An empty one is a key switched off.
///
/// An empty accelerator is not a bad one: registering "" fails, and would be
/// reported as a key another program holds on every start.
pub fn register(core: &'static Core, accelerator: &str, target: Target) {
    let accelerator = accelerator.trim().to_string();
    if accelerator.is_empty() {
        return;
    }
    core.shell.run_on_main(Box::new(move || {
        let result = core.platform.register_hotkey(&accelerator);
        // Recorded before anything else, so the settings row that set this
        // key can say whether Windows gave it.
        core.hotkeys.conflicts.note(&accelerator, result.is_ok());
        match result {
            Ok(id) => {
                if matches!(target, Target::Summon) {
                    // Rebinding to a key that works is the fix for the
                    // trouble a refused one raised, so it withdraws it.
                    crate::status::resolved(core, "summon-hotkey");
                    // In the log, because what the preferences ask for and
                    // what Windows gave can differ, and
                    // `measure-keystroke.ps1` presses the key this line names.
                    crate::say!("summon key registered: {accelerator}");
                } else {
                    crate::say!("hotkey registered: {accelerator} for {}", target.name());
                }
                core.hotkeys
                    .registered
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .push(Registration {
                        id,
                        accelerator,
                        target,
                    });
            }
            // Another program holds the combination. Reported rather than
            // fatal: one unusable key is no reason to refuse to start.
            Err(err) => crate::say!("could not register {accelerator}: {err}"),
        }
    }));
}

/// Releases `accelerator`, on the UI thread. An empty one was never registered.
pub fn release(core: &'static Core, accelerator: &str) {
    let accelerator = accelerator.trim().to_string();
    if accelerator.is_empty() {
        return;
    }
    core.shell.run_on_main(Box::new(move || {
        let gone: Vec<Registration> = {
            let mut registered = core.hotkeys.registered.lock().unwrap_or_else(|p| p.into_inner());
            let (gone, kept) = std::mem::take(&mut *registered)
                .into_iter()
                .partition(|one| one.accelerator == accelerator);
            *registered = kept;
            gone
        };
        for one in gone {
            if let Err(err) = core.platform.release_hotkey(one.id) {
                crate::say!("could not release {accelerator}: {err}");
            }
        }
        // Released accelerators are no longer in conflict.
        core.hotkeys.conflicts.note(&accelerator, true);
    }));
}

/// Re-attempts `RegisterHotKey` for any currently bound hotkey in `prefs` that Windows
/// previously refused (for example, right after the user turns off Windows' Print Screen
/// Snipping Tool toggle or quits a competing screenshot tool).
pub async fn retry_conflicts(core: &'static Core) {
    let refused: std::collections::HashSet<String> =
        core.hotkeys.conflicts.all().into_iter().collect();
    if refused.is_empty() {
        return;
    }
    let prefs = core.prefs.inner.lock().await.clone();
    let wanted = crate::hotkeys::from_prefs(&prefs);
    let already_registered: std::collections::HashSet<String> =
        core.hotkeys.registered().into_iter().collect();
    let mut retried: Vec<crate::hotkeys::Chord> = Vec::new();
    for hk in wanted {
        if refused.contains(&hk.accelerator)
            && !already_registered.contains(&hk.accelerator)
            && !retried.contains(&hk.chord)
        {
            retried.push(hk.chord);
            register(core, &hk.accelerator, hk.target);
        }
    }
}

/// Swaps one key for another.
///
/// The old one is released first: left registered, the previous combination
/// keeps doing what the new one now does, which looks like the setting was
/// ignored.
pub fn rebind(core: &'static Core, previous: &str, next: &str, target: Target) {
    release(core, previous);
    register(core, next, target);
}

/// Registers the keys bound to actions, releasing what the previous bindings held.
///
/// Only what changed: releasing and re-registering an unchanged accelerator
/// leaves a moment in which the key does nothing.
pub fn apply_bindings(core: &'static Core, previous: &[Binding], current: &[Binding]) {
    for binding in previous {
        if !current.iter().any(|b| b.accelerator == binding.accelerator) {
            release(core, &binding.accelerator);
        }
    }
    for binding in current {
        if previous.iter().any(|b| b == binding) {
            continue;
        }
        // Changed rather than new: the old meaning goes before the new one.
        if previous.iter().any(|b| b.accelerator == binding.accelerator) {
            release(core, &binding.accelerator);
        }
        register(core, &binding.accelerator, Target::Binding(binding.clone()));
    }
}

/// A registered key was pressed at `at`: whatever it does runs.
pub fn pressed(core: &'static Core, id: HotkeyId, at: std::time::Instant) {
    match core.hotkeys.target(id) {
        Some(target) => crate::hotkeys::dispatch(core, target, Heard::ByRegistration, at),
        None => crate::say!("hotkey {id} was pressed and nothing is registered under it"),
    }
}

/// Reads the platform's events on a registered thread, for as long as the core runs.
///
/// The thread waits on the channel. A quit wakes it through the platform, so
/// it ends with the stop rather than at the deadline.
fn serve(core: &'static Core) {
    let Some(events) = core.platform.take_events() else {
        crate::say!("the platform's events were already taken, so no hotkey press will be heard");
        return;
    };
    let platform = core.platform.clone();
    let spawned = core
        .threads
        .spawn("flashrail-platform-events", Writes::No, move |stop| {
            stop.on_raise(move || platform.wake_events());
            while let Ok(event) = events.recv() {
                if stop.requested() {
                    break;
                }
                match event {
                    PlatformEvent::Hotkey(id, at) => pressed(core, id, at),
                    PlatformEvent::Tray { button, at } => crate::tray::clicked(core, button, at),
                    // No native menu is ever attached to the icon.
                    PlatformEvent::Menu(_) | PlatformEvent::Wake => {}
                }
            }
        });
    if let Err(err) = spawned {
        crate::say!("no hotkey press will be heard: {err}");
    }
}
