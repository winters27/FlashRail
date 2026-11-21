//! `system_menu`: Alt+Space declined on a window by its handle, every other key menu let through.

use crate::support::OwnWindow;

const WM_SYSCOMMAND: u32 = 0x0112;
const SC_KEYMENU: usize = 0xF100;

/// Before the subclass, Alt+Space reaches the window; after it, only Alt with a letter
/// and Alt on its own do.
#[test]
fn decline_alt_space() {
    let window = OwnWindow::open(200, 100);

    window.send(WM_SYSCOMMAND, SC_KEYMENU, b' ' as isize);
    assert_eq!(window.reached(), vec![(WM_SYSCOMMAND, SC_KEYMENU, 32)]);

    assert!(flashrail_core::system_menu::decline_alt_space(window.hwnd));
    window.send(WM_SYSCOMMAND, SC_KEYMENU, b' ' as isize);
    window.send(WM_SYSCOMMAND, SC_KEYMENU | 0x0003, b' ' as isize);
    window.send(WM_SYSCOMMAND, SC_KEYMENU, b'f' as isize);
    window.send(WM_SYSCOMMAND, SC_KEYMENU, 0);

    assert_eq!(
        window.reached(),
        vec![
            (WM_SYSCOMMAND, SC_KEYMENU, 32),
            (WM_SYSCOMMAND, SC_KEYMENU, 102),
            (WM_SYSCOMMAND, SC_KEYMENU, 0),
        ]
    );

    assert!(
        !flashrail_core::system_menu::decline_alt_space(0),
        "no window, nothing installed"
    );
}
