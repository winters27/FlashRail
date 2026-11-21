//! What the launcher says to a screen reader: a minimal UI Automation provider hosted on the
//! launcher's window, raising a notification for each new thing the window says.
//!
//! GPUI's AccessKit adapter answers `WM_GETOBJECT` and keeps the window's tree (the field, the
//! list and its rows); this provider answers nothing there, since answering the root in its place
//! would replace AccessKit's tree. It only names itself and is the sender of the notifications,
//! which UI Automation routes to the window's element because the provider is hosted on the
//! window's handle, so a client subscribed at the desktop's root (as Narrator is) receives them.
//! Nothing is raised while no client listens.

use windows::core::{implement, Error, IUnknown, Result, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    IRawElementProviderSimple, IRawElementProviderSimple_Impl, NotificationKind_Other,
    NotificationProcessing_MostRecent, ProviderOptions, ProviderOptions_ServerSideProvider,
    UIA_ControlTypePropertyId, UIA_IsContentElementPropertyId, UIA_IsControlElementPropertyId,
    UIA_NamePropertyId, UIA_WindowControlTypeId, UiaClientsAreListening, UiaDisconnectProvider,
    UiaHostProviderFromHwnd, UiaRaiseNotificationEvent, UIA_PATTERN_ID, UIA_PROPERTY_ID,
};

/// The activity every announcement carries, so a client can tell the launcher's words apart.
pub const ACTIVITY: &str = "flashrail.status";

#[implement(IRawElementProviderSimple)]
struct Provider {
    hwnd: isize,
}

#[allow(non_snake_case)]
impl IRawElementProviderSimple_Impl for Provider_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(&self, _id: UIA_PATTERN_ID) -> Result<IUnknown> {
        Err(Error::empty())
    }

    fn GetPropertyValue(&self, id: UIA_PROPERTY_ID) -> Result<VARIANT> {
        Ok(match id {
            UIA_NamePropertyId => VARIANT::from(BSTR::from(super::WINDOW_TITLE)),
            UIA_ControlTypePropertyId => VARIANT::from(UIA_WindowControlTypeId.0),
            UIA_IsControlElementPropertyId | UIA_IsContentElementPropertyId => VARIANT::from(true),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: the launcher's window, which outlives the provider (dropped with its view).
        unsafe { UiaHostProviderFromHwnd(HWND(self.hwnd as *mut _)) }
    }
}

/// The provider of one launcher window. Made and used on the UI thread, which owns the window.
pub struct Announcer {
    provider: IRawElementProviderSimple,
}

impl Announcer {
    /// A provider hosted on the window `hwnd`.
    pub fn new(hwnd: isize) -> Self {
        Self {
            provider: Provider { hwnd }.into(),
        }
    }

    /// Raises `text` as a notification, when a client listens. The error is UI Automation's.
    pub fn say(&self, text: &str) -> Result<()> {
        // SAFETY: a question with no arguments.
        if !unsafe { UiaClientsAreListening() }.as_bool() {
            return Ok(());
        }
        // SAFETY: the provider is this window's, and the strings live through the call.
        unsafe {
            UiaRaiseNotificationEvent(
                &self.provider,
                NotificationKind_Other,
                NotificationProcessing_MostRecent,
                &BSTR::from(text),
                &BSTR::from(ACTIVITY),
            )
        }
    }
}

impl Drop for Announcer {
    fn drop(&mut self) {
        // SAFETY: lets go of every client's hold on this provider before its window goes.
        let _ = unsafe { UiaDisconnectProvider(&self.provider) };
    }
}
