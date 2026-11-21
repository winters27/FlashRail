//! What a screen reader reads from the launcher, read by a UI Automation client in this process
//! while the launcher runs in its child: the window's tree, and the notifications it raises.
//!
//! The client subscribes at the launcher's window and at the desktop's root, as Narrator does, so
//! each announcement is expected once at each. The two processes meet through files in the case's
//! folder: the child writes its window's handle, the client says when it listens, the child says
//! when it is done.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Ref, Result, BSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation8, IUIAutomation, IUIAutomation5, IUIAutomationElement,
    IUIAutomationNotificationEventHandler, IUIAutomationNotificationEventHandler_Impl,
    NotificationKind, NotificationProcessing, TreeScope_Descendants, TreeScope_Subtree,
    UIA_ListControlTypeId, UIA_ListItemControlTypeId, UIA_SelectionItemIsSelectedPropertyId,
};

/// The variable naming the case's folder to the child.
pub const DIR_VARIABLE: &str = "FLASHRAIL_UIA_CASE_DIR";

/// One notification as the client received it.
#[derive(Clone, Debug, PartialEq)]
struct Heard {
    scope: &'static str,
    text: String,
    activity: String,
    sender: String,
}

#[implement(IUIAutomationNotificationEventHandler)]
struct Handler {
    scope: &'static str,
    heard: Arc<Mutex<Vec<Heard>>>,
}

#[allow(non_snake_case)]
impl IUIAutomationNotificationEventHandler_Impl for Handler_Impl {
    fn HandleNotificationEvent(
        &self,
        sender: Ref<IUIAutomationElement>,
        _kind: NotificationKind,
        _processing: NotificationProcessing,
        display: &BSTR,
        activity: &BSTR,
    ) -> Result<()> {
        // SAFETY: a property read on the element UI Automation handed this call.
        let sender = sender
            .as_ref()
            .and_then(|e| unsafe { e.CurrentName() }.ok())
            .map(|name| name.to_string())
            .unwrap_or_default();
        self.heard.lock().unwrap().push(Heard {
            scope: self.scope,
            text: display.to_string(),
            activity: activity.to_string(),
            sender,
        });
        Ok(())
    }
}

/// What the client read of the window's tree while the root list was up.
#[derive(Debug, Default)]
struct Tree {
    name: String,
    framework: String,
    list: Option<String>,
    items: Vec<(String, bool)>,
}

fn wait_for(path: &Path, seconds: u64) -> bool {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(seconds) {
        if path.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

/// The window's tree: its name and framework, its list's name and each item's name and
/// selection, once the list has items (AccessKit builds the tree once a client first asks).
///
/// # Safety
///
/// Called on a thread in COM's multithreaded apartment, with objects made there.
unsafe fn read_tree(uia: &IUIAutomation, window: &IUIAutomationElement) -> Tree {
    let mut tree = Tree {
        name: window
            .CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default(),
        framework: window
            .CurrentFrameworkId()
            .map(|b| b.to_string())
            .unwrap_or_default(),
        ..Tree::default()
    };
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(10) {
        let all = uia
            .CreateTrueCondition()
            .and_then(|c| window.FindAll(TreeScope_Descendants, &c));
        if let Ok(all) = all {
            let (mut list, mut items) = (None, Vec::new());
            for at in 0..all.Length().unwrap_or(0) {
                let Ok(e) = all.GetElement(at) else { continue };
                let kind = e.CurrentControlType().unwrap_or_default();
                let name = e.CurrentName().map(|b| b.to_string()).unwrap_or_default();
                if kind == UIA_ListControlTypeId {
                    list = Some(name);
                } else if kind == UIA_ListItemControlTypeId {
                    let selected = e
                        .GetCurrentPropertyValue(UIA_SelectionItemIsSelectedPropertyId)
                        .ok()
                        .and_then(|v| bool::try_from(&v).ok())
                        .unwrap_or(false);
                    items.push((name, selected));
                }
            }
            if list.is_some() && !items.is_empty() {
                tree.list = list;
                tree.items = items;
                return tree;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    tree
}

/// The client: reads the tree, listens at the window and at the desktop's root until the child
/// is done, and gives back what it read and heard.
fn client(dir: PathBuf) -> (Tree, Vec<Heard>) {
    assert!(
        wait_for(&dir.join("hwnd.txt"), 60),
        "the child never wrote its window's handle"
    );
    let hwnd: isize = std::fs::read_to_string(dir.join("hwnd.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let heard = Arc::new(Mutex::new(Vec::new()));
    // SAFETY: this thread's own apartment, and COM calls on objects made in it.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        let uia: IUIAutomation =
            flashrail_core::com::create(&CUIAutomation8, CLSCTX_INPROC_SERVER).unwrap();
        let uia5: IUIAutomation5 = uia.cast().unwrap();
        let window = uia.ElementFromHandle(HWND(hwnd as *mut _)).unwrap();
        let tree = read_tree(&uia, &window);
        let root = uia.GetRootElement().unwrap();
        for (scope, element) in [("window", &window), ("desktop", &root)] {
            let handler: IUIAutomationNotificationEventHandler = Handler {
                scope,
                heard: heard.clone(),
            }
            .into();
            uia5.AddNotificationEventHandler(element, TreeScope_Subtree, None, &handler)
                .unwrap();
        }
        std::fs::write(dir.join("ready.txt"), "1").unwrap();
        assert!(
            wait_for(&dir.join("done.txt"), 60),
            "the child never said it was done"
        );
        // Events arrive on UI Automation's own threads; a moment lets the last one land.
        std::thread::sleep(Duration::from_millis(500));
        let _ = uia.RemoveAllEventHandlers();
        drop((window, root, uia5, uia));
        CoUninitialize();
        let heard = heard.lock().unwrap().clone();
        (tree, heard)
    }
}

/// The launcher's tree names the window, its list and each row, the first row selected; and
/// each new thing the window says is announced once, at the window and at the desktop's root.
pub fn the_launcher_is_read_and_heard_through_ui_automation() {
    let dir =
        flashrail_core::paths::workspace_root().join(format!("target/tmp/uia-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The child inherits it; nothing else in this process reads it.
    std::env::set_var(DIR_VARIABLE, &dir);
    let listening = {
        let dir = dir.clone();
        std::thread::spawn(move || client(dir))
    };
    crate::launcher::run_child("the_launcher_is_read_and_heard_through_ui_automation");
    let (tree, heard) = listening.join().expect("the client thread");
    let _ = std::fs::remove_dir_all(&dir);
    println!("real_window: the tree: {tree:?}");
    println!("real_window: heard: {heard:?}");
    assert_eq!(tree.name, "Flashrail", "the window's name");
    assert_eq!(tree.framework, "AccessKit", "the tree is still AccessKit's");
    assert_eq!(tree.list.as_deref(), Some("Results"), "the list's name");
    let titles: Vec<&str> = tree.items.iter().map(|(name, _)| name.as_str()).collect();
    assert!(
        titles.len() > 1 && titles.iter().all(|t| !t.is_empty()),
        "every row is named: {titles:?}"
    );
    let selected: Vec<usize> = (0..tree.items.len())
        .filter(|&at| tree.items[at].1)
        .collect();
    assert_eq!(selected, [0], "the first row is the one selected");
    for text in [
        "No results for zqx".to_string(),
        flashrail_core::launcher::enter::not_drawn("The clipboard history"),
    ] {
        for scope in ["window", "desktop"] {
            let times = heard
                .iter()
                .filter(|h| h.scope == scope && h.text == text)
                .count();
            assert_eq!(times, 1, "{text:?} heard at the {scope} {times} times");
        }
    }
    assert!(
        heard
            .iter()
            .all(|h| h.activity == flashrail_native::ui::uia::ACTIVITY && h.sender == "Flashrail"),
        "every announcement is the launcher's: {heard:?}"
    );
}
