//! `placement`: the launcher's window, by its handle, centred on a screen's work area.

use flashrail_core::placement::Area;

use crate::support::OwnWindow;

/// A 400 by 300 window is moved to the middle of an 800 by 600 area at (100, 50),
/// keeping its size; an area smaller than the window keeps its top-left corner on it.
#[test]
fn centre_in() {
    let window = OwnWindow::open(400, 300);
    let area = Area {
        left: 100,
        top: 50,
        right: 900,
        bottom: 650,
    };

    assert_eq!(flashrail_core::placement::centre_in(window.hwnd, area), Some((300, 200)));
    assert_eq!(window.rect(), (300, 200, 700, 500));

    let small = Area {
        left: -1000,
        top: 10,
        right: -800,
        bottom: 110,
    };
    assert_eq!(flashrail_core::placement::centre_in(window.hwnd, small), Some((-1000, 10)));
    assert_eq!(window.rect(), (-1000, 10, -600, 310));

    assert_eq!(
        flashrail_core::placement::centre_in(0, area),
        None,
        "no window, nothing moved"
    );
}
