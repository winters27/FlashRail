//! Windows battery-saver / energy-saver power source (design 9, 12.2, F1-D80, m9).
//!
//! Registers callbacks via `PowerSettingRegisterNotification` (`DEVICE_NOTIFY_CALLBACK`) for
//! both `GUID_POWER_SAVING_STATUS` and `GUID_ENERGY_SAVER_STATUS`. Each callback runs on an OS
//! pool thread, updates the atomic state, and posts `WAKE_POWER_CHANGED` onto the index's
//! [`CompletionPort`] (delivering the current value within ~50 ms of registration).

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;

use windows::core::GUID;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Power::{
    GetSystemPowerStatus, PowerSettingRegisterNotification, PowerSettingUnregisterNotification,
    DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY, POWERBROADCAST_SETTING, SYSTEM_POWER_STATUS,
};
use windows::Win32::UI::WindowsAndMessaging::DEVICE_NOTIFY_CALLBACK;

use super::port::CompletionPort;
use crate::platform::PowerSource;

/// Completion-port wake key posted whenever a power-saving setting callback delivers a value.
pub const WAKE_POWER_CHANGED: usize = 0x504F_5752;

/// `GUID_POWER_SAVING_STATUS` (`E00958C0-C213-4ACE-AC77-FECCED2EEEA5`).
const GUID_POWER_SAVING_STATUS: GUID = GUID::from_u128(0xE00958C0_C213_4ACE_AC77_FECCED2EEEA5);
/// `GUID_ENERGY_SAVER_STATUS` (`550E8400-E29B-41D4-A716-446655440000`, Windows 11 24H2+).
const GUID_ENERGY_SAVER_STATUS: GUID = GUID::from_u128(0x550E8400_E29B_41D4_A716_446655440000);

struct SharedPower {
    power_saving: AtomicBool,
    energy_saver: AtomicBool,
    changed: AtomicBool,
    deliveries: AtomicU32,
    port: Option<CompletionPort>,
}

impl SharedPower {
    fn is_saver(&self) -> bool {
        self.power_saving.load(Ordering::Acquire) || self.energy_saver.load(Ordering::Acquire)
    }
}

unsafe extern "system" fn power_callback(
    context: *const c_void,
    _event_type: u32,
    setting: *const c_void,
) -> u32 {
    if context.is_null() || setting.is_null() {
        return 0;
    }
    let shared = &*(context as *const SharedPower);
    let pbs = &*(setting as *const POWERBROADCAST_SETTING);
    let guid = pbs.PowerSetting;
    let value = if pbs.DataLength >= 4 {
        std::ptr::read_unaligned(pbs.Data.as_ptr() as *const u32)
    } else if pbs.DataLength >= 1 {
        u32::from(pbs.Data[0])
    } else {
        0
    };
    let on = value != 0;
    if guid == GUID_POWER_SAVING_STATUS {
        shared.power_saving.store(on, Ordering::Release);
    } else if guid == GUID_ENERGY_SAVER_STATUS {
        shared.energy_saver.store(on, Ordering::Release);
    }
    shared.changed.store(true, Ordering::Release);
    let count = shared.deliveries.fetch_add(1, Ordering::AcqRel) + 1;
    if let Some(port) = &shared.port {
        let _ = port.post(WAKE_POWER_CHANGED, u32::from(shared.is_saver()), count as usize);
    }
    0
}

struct Registration {
    handle: HPOWERNOTIFY,
    /// Kept alive until `PowerSettingUnregisterNotification` completes.
    _subscribe: Box<DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS>,
}

/// Windows [`PowerSource`] backed by `PowerSettingRegisterNotification`.
pub struct WinPowerSource {
    shared: Arc<SharedPower>,
    regs: Vec<Registration>,
}

// SAFETY: `HPOWERNOTIFY` handles are unregistered before dropping `shared`.
unsafe impl Send for WinPowerSource {}

impl WinPowerSource {
    /// Registers for `GUID_POWER_SAVING_STATUS` and `GUID_ENERGY_SAVER_STATUS` notifications.
    /// When `port` is `Some`, each callback (including the immediate initial delivery) posts
    /// `WAKE_POWER_CHANGED` onto `port`.
    pub fn new(port: Option<CompletionPort>) -> Self {
        let mut status = SYSTEM_POWER_STATUS::default();
        let initial = unsafe { GetSystemPowerStatus(&mut status) }.is_ok()
            && (status.SystemStatusFlag & 1) != 0;

        let shared = Arc::new(SharedPower {
            power_saving: AtomicBool::new(initial),
            energy_saver: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            deliveries: AtomicU32::new(0),
            port,
        });

        let mut regs = Vec::new();
        for guid in [GUID_POWER_SAVING_STATUS, GUID_ENERGY_SAVER_STATUS] {
            let subscribe = Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(power_callback),
                Context: Arc::as_ptr(&shared) as *mut c_void,
            });
            let mut reg_ptr: *mut c_void = std::ptr::null_mut();
            // SAFETY: `subscribe` is boxed and kept alive in `regs` until unregistered in `Drop`;
            // `shared` outlives `regs` because `regs` is dropped before `shared` in `Drop`.
            let err = unsafe {
                PowerSettingRegisterNotification(
                    &guid,
                    DEVICE_NOTIFY_CALLBACK,
                    HANDLE((&*subscribe as *const DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS) as *mut c_void),
                    &mut reg_ptr,
                )
            };
            if err.0 == 0 && !reg_ptr.is_null() {
                regs.push(Registration {
                    handle: HPOWERNOTIFY(reg_ptr as isize),
                    _subscribe: subscribe,
                });
            }
        }

        Self { shared, regs }
    }

    /// Number of callbacks delivered by Windows since registration.
    pub fn deliveries(&self) -> u32 {
        self.shared.deliveries.load(Ordering::Acquire)
    }
}

impl PowerSource for WinPowerSource {
    fn saver(&self) -> bool {
        self.shared.is_saver()
    }

    fn changed(&mut self) -> bool {
        self.shared.changed.swap(false, Ordering::AcqRel)
    }
}

impl Drop for WinPowerSource {
    fn drop(&mut self) {
        // Unregister all OS callbacks BEFORE dropping `self.shared` so no in-flight pool-thread
        // callback can dereference `Context` after free.
        for reg in self.regs.drain(..) {
            unsafe {
                let _ = PowerSettingUnregisterNotification(reg.handle);
            }
        }
    }
}
