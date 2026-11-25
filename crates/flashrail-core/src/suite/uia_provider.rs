//! A window in a process of its own whose UI Automation tree comes from a server-side provider.
//!
//! A stand-in built from a Win32 common control (a `SysTabControl32`) is served by UI
//! Automation's client-side proxy, which reads the control with window messages: a hang in its
//! window procedure tests the proxy's own message wait, never the client's transaction timeout,
//! which governs calls to a provider. This window is a provider: UI Automation calls it, in the
//! helper process, and a call that sleeps is a provider that stopped answering, as a browser
//! whose interface thread is stuck is.
//!
//! [`stood_up`] runs this test binary again at the ignored case [`host`], which makes the window
//! as `FLASHRAIL_UIA_PROVIDER` says (`<layout>:<mode>:<class>`), and finds the window by its
//! class. Dropping the [`Provider`] ends the helper.

#![cfg(windows)]

use std::sync::Arc;
use std::time::Duration;

use windows::core::{implement, IUnknownImpl, BSTR, PCWSTR};
use windows::Win32::Foundation::VARIANT_TRUE;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Com::SAFEARRAY;
use windows::Win32::System::Ole::{SafeArrayCreateVector, SafeArrayPutElement};
use windows::Win32::System::Variant::{VARIANT, VT_BOOL, VT_BSTR, VT_I4};
use windows::Win32::UI::Accessibility::{
    IInvokeProvider, IInvokeProvider_Impl, IRawElementProviderFragment,
    IRawElementProviderFragmentRoot, IRawElementProviderFragmentRoot_Impl,
    IRawElementProviderFragment_Impl, IRawElementProviderSimple, IRawElementProviderSimple_Impl,
    ISelectionItemProvider, ISelectionItemProvider_Impl, NavigateDirection,
    NavigateDirection_FirstChild, NavigateDirection_LastChild, NavigateDirection_NextSibling,
    NavigateDirection_Parent, NavigateDirection_PreviousSibling, ProviderOptions,
    ProviderOptions_ServerSideProvider, UIA_ButtonControlTypeId, UIA_ControlTypePropertyId,
    UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_NamePropertyId, UIA_PaneControlTypeId,
    UIA_SelectionItemPatternId, UIA_TabControlTypeId,
    UIA_TabItemControlTypeId, UiaAppendRuntimeId, UiaHostProviderFromHwnd, UiaRect,
    UiaReturnRawElementProvider, UiaRootObjectId, UIA_PATTERN_ID, UIA_PROPERTY_ID,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetMessageW, PostQuitMessage,
    RegisterClassW, SetWindowTextW, MSG, WM_DESTROY, WM_GETOBJECT, WNDCLASSW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

/// How the provider's tree is laid out below its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    /// A tab control with three tabs, `one`, `two` and `three`.
    Strip,
    /// Two tab controls side by side, three tabs each; asking for the second's children never
    /// answers.
    TwoStripsSecondHung,
    /// [`HUNG_PANES`] panes, each holding one button; once armed ([`Provider::arm`]), asking
    /// for a pane's children never answers.
    HungPanes,
    /// One button, `Press me`, which sets the window's title to `pressed` when invoked.
    Button,
    /// Twenty panes, each holding a tab control with no tabs: a walk asks for children forty
    /// times before it has looked everywhere.
    ManyPanes,
}

/// How the provider answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    /// At once, but where the layout says a call never answers.
    Healthy,
    /// The window never answers the connection (`WM_GETOBJECT`).
    NoConnection,
    /// The connection is answered, the window's own element included; every call on an element
    /// below it never answers.
    StopsAfterConnect,
    /// Once armed ([`Provider::arm`]), each ask for a tab control's or a pane's children takes
    /// 700 ms: one call of the client's, slower than 500 ms and faster than 2 s.
    Slow,
    /// Once armed, the first ask for a tab control's children holds until the case lets it go
    /// ([`Provider::release`]), and every ask after it answers at once: a browser slow once
    /// under load, past one call's wait when the case lets go only after that call ran out.
    SlowOnce,
    /// Once armed, each ask for a tab's selection pattern holds until the case lets it go, or
    /// [`HOLD`] at most: a call that answers inside the client's wait, late.
    HoldsPattern,
    /// Once armed, each selection of a tab holds as [`Mode::HoldsPattern`]'s ask does.
    HoldsSelect,
}

/// The longest [`Mode::HoldsPattern`] and [`Mode::HoldsSelect`] hold a call: under the client's
/// 2 s wait, so the call answers rather than runs out, whenever the case lets it go.
pub(crate) const HOLD: Duration = Duration::from_millis(1500);

/// What "never answers" is: longer than any wait a client here sets, and than UI Automation's
/// own 20 s, so the client's timeout is what ends the call.
pub(crate) const NEVER: Duration = Duration::from_secs(25);

/// The longest a case waits for its provider to come up or to begin holding a call. Neither
/// is a claim: each only turns a provider that never gets there into a failure, not a hang.
const STAND_UP: Duration = Duration::from_secs(20);

/// One of a provider's two named events: `stalled`, set by the helper when a call begins to
/// hold, and `release`, set by the case to let a [`Mode::SlowOnce`] hold go. The case makes
/// them before the helper starts and the helper opens the same two, so neither side can miss
/// the other's.
fn event(class: &str, what: &str) -> isize {
    use windows::Win32::System::Threading::CreateEventW;
    let name: Vec<u16> = format!("Local\\{class}.{what}")
        .encode_utf16()
        .chain([0])
        .collect();
    // SAFETY: a manual-reset event, unset, named by a string that outlives the call.
    let made = unsafe { CreateEventW(None, true, false, PCWSTR(name.as_ptr())) };
    made.expect("a provider's event").0 as isize
}

fn set(event: isize) {
    // SAFETY: an event this process opened and holds until it ends.
    let _ = unsafe { windows::Win32::System::Threading::SetEvent(HANDLE(event as *mut _)) };
}
/// What [`Mode::Slow`] costs a call.
pub(crate) const SLOW: Duration = Duration::from_millis(700);

/// How many panes [`Layout::HungPanes`] has. A walk that asks every one waits a full call's
/// wait per pane, so the more there are, the further that walk's least time sits from one wait.
pub(crate) const HUNG_PANES: usize = 6;

/// A provider's window, in its helper process.
pub(crate) struct Provider {
    pub(crate) window: isize,
    helper: crate::helper::Helper,
    /// Set by the helper when one of its calls begins to hold.
    stalled: isize,
    /// Set by the case to let a [`Mode::SlowOnce`] hold go.
    release: isize,
}

impl Drop for Provider {
    fn drop(&mut self) {
        let _ = self.helper.kill();
        let _ = self.helper.wait();
        for event in [self.stalled, self.release] {
            // SAFETY: events this case made and closes once.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(HANDLE(event as *mut _)) };
        }
    }
}

/// Starts a helper process with a provider laid out as `layout` and answering as `mode`, and
/// answers once its window is there.
pub(crate) fn stood_up(layout: Layout, mode: Mode) -> Provider {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_nanos())
        .unwrap_or_default();
    let class = format!("FlashrailUiaProvider{}x{nanos}", std::process::id());
    let (stalled, release) = (event(&class, "stalled"), event(&class, "release"));
    let mut spec = crate::helper::Spec::new(std::env::current_exe().expect("this test binary"));
    spec.args([
        "--exact",
        "suite::uia_provider::host",
        "--ignored",
        "--test-threads=1",
        "--quiet",
    ])
    .env(
        "FLASHRAIL_UIA_PROVIDER",
        format!("{layout:?}:{mode:?}:{class}"),
    )
    .stdout(crate::helper::Io::Null)
    .stderr(crate::helper::Io::Null);
    let helper = crate::helper::spawn_helper(None, None, &spec).expect("the provider's helper");
    let wide: Vec<u16> = class.encode_utf16().chain([0]).collect();
    let deadline = std::time::Instant::now() + STAND_UP;
    loop {
        // SAFETY: the class name is a live wide string for the call.
        if let Ok(window) = unsafe { FindWindowW(PCWSTR(wide.as_ptr()), PCWSTR::null()) } {
            if !window.is_invalid() {
                return Provider {
                    window: window.0 as isize,
                    helper,
                    stalled,
                    release,
                };
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the provider's window never came"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// One element of the provider's tree.
struct Node {
    kind: i32,
    name: &'static str,
    parent: Option<usize>,
    children: Vec<usize>,
    /// Asking for its children never answers.
    hangs: bool,
    invokable: bool,
    /// A tab: it has a selection pattern, which counts each ask for it and each selection in
    /// the window's title ([`Tree::note`]).
    selectable: bool,
    /// How many times its selection pattern was asked for since the provider was armed: a read
    /// of the strip asks each tab's once (for whether it is selected), and a switch asks the tab
    /// it picks a second time, which is the ask [`Mode::HoldsPattern`] holds.
    asked_armed: std::sync::atomic::AtomicUsize,
}

struct Tree {
    window: isize,
    mode: Mode,
    nodes: Vec<Node>,
    /// Whether a layout or mode that waits for it now hangs or slows ([`Provider::arm`]).
    armed: std::sync::atomic::AtomicBool,
    /// Whether the layout and mode hang or slow only once armed.
    waits_to_be_armed: bool,
    /// Whether [`Mode::SlowOnce`] has been slow.
    slowed: std::sync::atomic::AtomicBool,
    /// The case's events ([`event`]): set when a call begins to hold, and waited on by a
    /// [`Mode::SlowOnce`] hold.
    stalled: isize,
    release: isize,
    /// How many times a tab's selection pattern was asked for, and a tab selected.
    asks: std::sync::atomic::AtomicUsize,
    selects: std::sync::atomic::AtomicUsize,
}

impl Tree {
    fn of(window: isize, layout: Layout, mode: Mode, class: &str) -> Tree {
        let mut tree = Tree {
            stalled: event(class, "stalled"),
            release: event(class, "release"),
            window,
            mode,
            nodes: vec![Node {
                kind: 0,
                name: "",
                parent: None,
                children: Vec::new(),
                hangs: false,
                invokable: false,
                selectable: false,
                asked_armed: std::sync::atomic::AtomicUsize::new(0),
            }],
            armed: std::sync::atomic::AtomicBool::new(false),
            waits_to_be_armed: layout == Layout::HungPanes
                || mode == Mode::Slow
                || mode == Mode::SlowOnce
                || mode == Mode::HoldsPattern
                || mode == Mode::HoldsSelect,
            slowed: std::sync::atomic::AtomicBool::new(false),
            asks: std::sync::atomic::AtomicUsize::new(0),
            selects: std::sync::atomic::AtomicUsize::new(0),
        };
        let strip = |tree: &mut Tree, hangs: bool| {
            let at = tree.add(0, UIA_TabControlTypeId.0, "", hangs, false);
            for name in ["one", "two", "three"] {
                let tab = tree.add(at, UIA_TabItemControlTypeId.0, name, false, false);
                tree.nodes[tab].selectable = true;
            }
        };
        match layout {
            Layout::Strip => strip(&mut tree, false),
            Layout::TwoStripsSecondHung => {
                strip(&mut tree, false);
                strip(&mut tree, true);
            }
            Layout::HungPanes => {
                for _ in 0..HUNG_PANES {
                    let pane = tree.add(0, UIA_PaneControlTypeId.0, "a pane", true, false);
                    tree.add(pane, UIA_ButtonControlTypeId.0, "a button", false, true);
                }
            }
            Layout::Button => {
                tree.add(0, UIA_ButtonControlTypeId.0, "Press me", false, true);
            }
            Layout::ManyPanes => {
                for _ in 0..20 {
                    let pane = tree.add(0, UIA_PaneControlTypeId.0, "a pane", false, false);
                    tree.add(pane, UIA_TabControlTypeId.0, "", false, false);
                }
            }
        }
        tree
    }

    fn add(
        &mut self,
        parent: usize,
        kind: i32,
        name: &'static str,
        hangs: bool,
        invokable: bool,
    ) -> usize {
        let at = self.nodes.len();
        self.nodes.push(Node {
            kind,
            name,
            parent: Some(parent),
            children: Vec::new(),
            hangs,
            invokable,
            selectable: false,
            asked_armed: std::sync::atomic::AtomicUsize::new(0),
        });
        self.nodes[parent].children.push(at);
        at
    }

    /// Writes the counts into the window's title, `asks <n> selects <n>`, which the case reads
    /// ([`Provider::counts`]).
    fn note(&self) {
        use std::sync::atomic::Ordering;
        let title: Vec<u16> = format!(
            "asks {} selects {}",
            self.asks.load(Ordering::SeqCst),
            self.selects.load(Ordering::SeqCst)
        )
        .encode_utf16()
        .chain([0])
        .collect();
        // SAFETY: the provider's own window; the title outlives the call.
        let _ = unsafe { SetWindowTextW(HWND(self.window as *mut _), PCWSTR(title.as_ptr())) };
    }

    /// Holds a call of [`Mode::HoldsPattern`] or [`Mode::HoldsSelect`], once armed: says so,
    /// then waits for the case to let it go, [`HOLD`] at most.
    fn hold(&self, mode: Mode) {
        use std::sync::atomic::Ordering;
        if self.mode != mode || !self.armed.load(Ordering::SeqCst) {
            return;
        }
        set(self.stalled);
        // SAFETY: the case's event, held by this process until it ends.
        unsafe {
            windows::Win32::System::Threading::WaitForSingleObject(
                HANDLE(self.release as *mut _),
                HOLD.as_millis() as u32,
            );
        }
    }
}

#[implement(
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot,
    IInvokeProvider,
    ISelectionItemProvider
)]
struct Element {
    tree: Arc<Tree>,
    at: usize,
}

impl Element {
    fn node(&self) -> &Node {
        &self.tree.nodes[self.at]
    }

    fn fragment(&self, at: usize) -> IRawElementProviderFragment {
        Element {
            tree: Arc::clone(&self.tree),
            at,
        }
        .into()
    }

    /// Where a call waits as the mode and layout say.
    fn wait(&self, children: bool) {
        use std::sync::atomic::Ordering;
        let armed = !self.tree.waits_to_be_armed || self.tree.armed.load(Ordering::SeqCst);
        let kind = self.node().kind;
        let stuck = match self.tree.mode {
            // Below the window's own element: a call on that element is still part of the
            // connection, under the client's connection timeout, not its transaction timeout.
            Mode::StopsAfterConnect if self.at != 0 => Some(NEVER),
            Mode::Slow
                if children
                    && armed
                    && (kind == UIA_TabControlTypeId.0 || kind == UIA_PaneControlTypeId.0) =>
            {
                Some(SLOW)
            }
            Mode::SlowOnce
                if children
                    && armed
                    && kind == UIA_TabControlTypeId.0
                    && !self.tree.slowed.swap(true, Ordering::SeqCst) =>
            {
                set(self.tree.stalled);
                // SAFETY: the case's event, held by this process until it ends.
                unsafe {
                    windows::Win32::System::Threading::WaitForSingleObject(
                        HANDLE(self.tree.release as *mut _),
                        NEVER.as_millis() as u32,
                    );
                }
                None
            }
            _ if children && armed && self.node().hangs => Some(NEVER),
            _ => None,
        };
        if let Some(stuck) = stuck {
            set(self.tree.stalled);
            std::thread::sleep(stuck);
        }
    }
}

fn nothing<T>() -> windows::core::Result<T> {
    Err(windows::core::Error::empty())
}

impl IRawElementProviderSimple_Impl for Element_Impl {
    fn ProviderOptions(&self) -> windows::core::Result<ProviderOptions> {
        // Called on the window's thread, as a browser's interface thread is: a call that never
        // answers holds every call after it, and each of those gives up on its own wait.
        Ok(ProviderOptions_ServerSideProvider)
    }

    fn GetPatternProvider(
        &self,
        pattern: UIA_PATTERN_ID,
    ) -> windows::core::Result<windows::core::IUnknown> {
        if pattern == UIA_InvokePatternId && self.node().invokable {
            let invoke: IInvokeProvider = self.to_interface();
            return windows::core::Interface::cast(&invoke);
        }
        if pattern == UIA_SelectionItemPatternId && self.node().selectable {
            use std::sync::atomic::Ordering;
            self.tree.asks.fetch_add(1, Ordering::SeqCst);
            self.tree.note();
            if self.tree.armed.load(Ordering::SeqCst)
                && self.node().asked_armed.fetch_add(1, Ordering::SeqCst) >= 1
            {
                self.tree.hold(Mode::HoldsPattern);
            }
            let selection: ISelectionItemProvider = self.to_interface();
            return windows::core::Interface::cast(&selection);
        }
        nothing()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> windows::core::Result<VARIANT> {
        let mut value = VARIANT::default();
        // The window's own properties come from its host and are part of the connection, which
        // answers in every mode but `NoConnection`.
        if self.at == 0 {
            return Ok(value);
        }
        self.wait(false);
        // SAFETY: the variant is written as the type it is given.
        unsafe {
            let inner = &mut *value.Anonymous.Anonymous;
            if property == UIA_ControlTypePropertyId {
                inner.vt = VT_I4;
                inner.Anonymous.lVal = self.node().kind;
            } else if property == UIA_NamePropertyId {
                inner.vt = VT_BSTR;
                inner.Anonymous.bstrVal = std::mem::ManuallyDrop::new(BSTR::from(self.node().name));
            } else if property == UIA_IsEnabledPropertyId {
                inner.vt = VT_BOOL;
                inner.Anonymous.boolVal = VARIANT_TRUE;
            }
        }
        Ok(value)
    }

    fn HostRawElementProvider(&self) -> windows::core::Result<IRawElementProviderSimple> {
        if self.at == 0 {
            // SAFETY: the window this provider was made for.
            return unsafe { UiaHostProviderFromHwnd(HWND(self.tree.window as *mut _)) };
        }
        nothing()
    }
}

impl IRawElementProviderFragment_Impl for Element_Impl {
    fn Navigate(
        &self,
        direction: NavigateDirection,
    ) -> windows::core::Result<IRawElementProviderFragment> {
        let node = self.node();
        let into =
            direction == NavigateDirection_FirstChild || direction == NavigateDirection_LastChild;
        self.wait(into);
        let sibling = |step: isize| -> Option<usize> {
            let parent = node.parent?;
            let siblings = &self.tree.nodes[parent].children;
            let here = siblings.iter().position(|one| *one == self.at)? as isize;
            siblings.get(usize::try_from(here + step).ok()?).copied()
        };
        let found = if direction == NavigateDirection_Parent {
            node.parent
        } else if direction == NavigateDirection_FirstChild {
            node.children.first().copied()
        } else if direction == NavigateDirection_LastChild {
            node.children.last().copied()
        } else if direction == NavigateDirection_NextSibling {
            sibling(1)
        } else if direction == NavigateDirection_PreviousSibling {
            sibling(-1)
        } else {
            None
        };
        match found {
            Some(at) => Ok(self.fragment(at)),
            None => nothing(),
        }
    }

    fn GetRuntimeId(&self) -> windows::core::Result<*mut SAFEARRAY> {
        if self.at == 0 {
            return Ok(std::ptr::null_mut());
        }
        // SAFETY: a two-element array of `i32`, each element written within its bounds.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, 2);
            for (index, part) in [UiaAppendRuntimeId as i32, self.at as i32]
                .iter()
                .enumerate()
            {
                SafeArrayPutElement(array, &(index as i32), (part as *const i32).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> windows::core::Result<UiaRect> {
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> windows::core::Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> windows::core::Result<IRawElementProviderFragmentRoot> {
        Ok(Element {
            tree: Arc::clone(&self.tree),
            at: 0,
        }
        .into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Element_Impl {
    fn ElementProviderFromPoint(
        &self,
        _x: f64,
        _y: f64,
    ) -> windows::core::Result<IRawElementProviderFragment> {
        nothing()
    }

    fn GetFocus(&self) -> windows::core::Result<IRawElementProviderFragment> {
        nothing()
    }
}

impl IInvokeProvider_Impl for Element_Impl {
    fn Invoke(&self) -> windows::core::Result<()> {
        let title: Vec<u16> = "pressed".encode_utf16().chain([0]).collect();
        // SAFETY: the provider's own window; the title outlives the call.
        unsafe { SetWindowTextW(HWND(self.tree.window as *mut _), PCWSTR(title.as_ptr())) }
    }
}

impl ISelectionItemProvider_Impl for Element_Impl {
    fn Select(&self) -> windows::core::Result<()> {
        self.tree.hold(Mode::HoldsSelect);
        self.tree
            .selects
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.tree.note();
        Ok(())
    }

    fn AddToSelection(&self) -> windows::core::Result<()> {
        nothing()
    }

    fn RemoveFromSelection(&self) -> windows::core::Result<()> {
        nothing()
    }

    fn IsSelected(&self) -> windows::core::Result<windows::core::BOOL> {
        Ok(false.into())
    }

    fn SelectionContainer(&self) -> windows::core::Result<IRawElementProviderSimple> {
        nothing()
    }
}

thread_local! {
    /// The window's root provider, its tree and how it answers, made with the window.
    static ROOT: std::cell::RefCell<Option<(IRawElementProviderSimple, Arc<Tree>, Mode)>> =
        const { std::cell::RefCell::new(None) };
}

/// The message [`Provider::arm`] sends.
const ARM: u32 = 0x8000 + 0x51;

impl Provider {
    /// Waits until one of the provider's calls has begun to hold ([`STAND_UP`] at most).
    pub(crate) fn stalled(&self) {
        use windows::Win32::Foundation::WAIT_OBJECT_0;
        // SAFETY: an event this case made and holds.
        let waited = unsafe {
            windows::Win32::System::Threading::WaitForSingleObject(
                HANDLE(self.stalled as *mut _),
                STAND_UP.as_millis() as u32,
            )
        };
        assert_eq!(waited, WAIT_OBJECT_0, "the provider never began to hold a call");
    }

    /// Lets a [`Mode::SlowOnce`] hold go, and any that comes after it.
    pub(crate) fn release(&self) {
        set(self.release);
    }

    /// How many times a tab's selection pattern has been asked for and a tab selected, read from
    /// the window's title ([`Tree::note`]); `(0, 0)` before either.
    pub(crate) fn counts(&self) -> (usize, usize) {
        use windows::Win32::UI::WindowsAndMessaging::GetWindowTextW;
        let mut text = [0u16; 64];
        // SAFETY: a buffer of its own length, for the provider's window.
        let length = unsafe { GetWindowTextW(HWND(self.window as *mut _), &mut text) };
        let title = String::from_utf16_lossy(&text[..length.max(0) as usize]);
        let mut words = title.split(' ');
        match (words.next(), words.next(), words.next(), words.next()) {
            (Some("asks"), Some(asks), Some("selects"), Some(selects)) => (
                asks.parse().unwrap_or_default(),
                selects.parse().unwrap_or_default(),
            ),
            _ => (0, 0),
        }
    }

    /// A deadline that passes the moment one of this provider's calls begins to hold: a thread
    /// waits on the provider's `stalled` event and ends the deadline then, so the call it holds
    /// is the one the deadline passes during, however slow the machine (it holds
    /// [`HOLD`] or [`SLOW`] at most, far past the thread's waking). The thread ends with the
    /// hold; the deadline's own wait is only a hang breaker.
    pub(crate) fn deadline_ending_at_the_hold(&self) -> crate::uia::Deadline {
        let ended = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let flip = std::sync::Arc::clone(&ended);
        let stalled = self.stalled;
        std::thread::spawn(move || {
            // SAFETY: an event this case made and holds while the provider lives.
            unsafe {
                windows::Win32::System::Threading::WaitForSingleObject(
                    HANDLE(stalled as *mut _),
                    STAND_UP.as_millis() as u32,
                );
            }
            flip.store(1, std::sync::atomic::Ordering::Release);
        });
        crate::uia::Deadline::after(STAND_UP).while_summon(ended, 0)
    }

    /// From now on the layout or mode that waits for it hangs or slows: a case reads the window
    /// once, answered at once (which pays the connection to a new process), before arming it.
    pub(crate) fn arm(&self) {
        // SAFETY: a message to the helper's window, answered by its procedure at once.
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                HWND(self.window as *mut _),
                ARM,
                None,
                None,
            );
        }
    }
}

extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if message == ARM {
        ROOT.with(|root| {
            if let Some((_, tree, _)) = root.borrow().as_ref() {
                tree.armed.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        return LRESULT(1);
    }
    if message == WM_GETOBJECT && l.0 as i32 == UiaRootObjectId {
        let root = ROOT.with(|root| {
            root.borrow()
                .as_ref()
                .map(|(root, _, mode)| (root.clone(), *mode))
        });
        if let Some((root, mode)) = root {
            if mode == Mode::NoConnection {
                std::thread::sleep(NEVER);
            }
            // SAFETY: the window procedure's own arguments, and the provider made for it.
            return unsafe { UiaReturnRawElementProvider(window, w, l, &root) };
        }
    }
    if message == WM_DESTROY {
        // SAFETY: called on the thread whose loop it ends.
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    // SAFETY: the window procedure's own arguments, handed on.
    unsafe { DefWindowProcW(window, message, w, l) }
}

/// The helper's side: makes the window `FLASHRAIL_UIA_PROVIDER` describes and answers it until
/// the case ends this process (a minute at most). Nothing without the variable.
#[test]
#[ignore]
fn host() {
    let Ok(described) = std::env::var("FLASHRAIL_UIA_PROVIDER") else {
        return;
    };
    let mut parts = described.splitn(3, ':');
    let (Some(layout), Some(mode), Some(class)) = (parts.next(), parts.next(), parts.next()) else {
        panic!("FLASHRAIL_UIA_PROVIDER is <layout>:<mode>:<class>, not {described}");
    };
    let layout = [
        Layout::Strip,
        Layout::TwoStripsSecondHung,
        Layout::HungPanes,
        Layout::Button,
        Layout::ManyPanes,
    ]
    .into_iter()
    .find(|one| format!("{one:?}") == layout)
    .expect("a layout");
    let mode = [
        Mode::Healthy,
        Mode::NoConnection,
        Mode::StopsAfterConnect,
        Mode::Slow,
        Mode::SlowOnce,
        Mode::HoldsPattern,
        Mode::HoldsSelect,
    ]
    .into_iter()
    .find(|one| format!("{one:?}") == mode)
    .expect("a mode");
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    });
    let named = class.to_string();
    let class: Vec<u16> = class.encode_utf16().chain([0]).collect();
    // SAFETY: the class name outlives the window; the window is used on this thread only; the
    // apartment is the process's for as long as it runs.
    unsafe {
        let register = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&register);
        let title: Vec<u16> = "a provider's tabs - Microsoft Edge"
            .encode_utf16()
            .chain([0])
            .collect();
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_VISIBLE,
            -4000,
            -4000,
            420,
            200,
            None,
            None,
            None,
            None,
        )
        .expect("the provider's window");
        let tree = Arc::new(Tree::of(window.0 as isize, layout, mode, &named));
        let root: IRawElementProviderSimple = Element {
            tree: Arc::clone(&tree),
            at: 0,
        }
        .into();
        ROOT.with(|slot| *slot.borrow_mut() = Some((root, tree, mode)));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
}
