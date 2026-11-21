//! The tooltip as drawn: placed from where this frame put the element it describes, and not
//! drawn at all when this frame did not draw that element.
//!
//! Each element with a tooltip notes its bounds as it is prepainted. The tooltip is the last
//! thing the launcher draws, so by its own prepaint every element earlier in the tree has noted
//! this frame's bounds: one frame decides both where the tooltip goes and whether it goes at
//! all, and no later frame (which nothing might ask for) is needed to take it down.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::{
    point, px, AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, Pixels, Window,
};
use flashrail_core::launcher::hint;

use crate::ui::launcher::HintOn;

/// Where each element with a tooltip was prepainted this frame.
pub type Noted = Rc<RefCell<Vec<(HintOn, Bounds<Pixels>)>>>;

/// `child`, a tooltip `size` big laid out at the window's origin, moved beside the element `on`
/// as this frame drew it; when this frame drew no such element, nothing, and `gone` runs after
/// the frame.
pub struct Placed {
    child: AnyElement,
    on: HintOn,
    noted: Noted,
    size: (f32, f32),
    gone: Option<Box<dyn FnOnce(&mut Window, &mut App)>>,
}

impl Placed {
    pub fn new(
        child: impl IntoElement,
        on: HintOn,
        noted: Noted,
        size: (f32, f32),
        gone: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> Placed {
        Placed {
            child: child.into_any_element(),
            on,
            noted,
            size,
            gone: Some(Box::new(gone)),
        }
    }
}

impl IntoElement for Placed {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Placed {
    type RequestLayoutState = ();
    /// Whether the tooltip is drawn this frame.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let around = self
            .noted
            .borrow()
            .iter()
            .find(|(on, _)| *on == self.on)
            .map(|(_, at)| *at);
        let Some(around) = around else {
            if let Some(gone) = self.gone.take() {
                window.defer(cx, gone);
            }
            return false;
        };
        let (width, height) = self.size;
        let (left, top) = hint::place(
            hint::Rect {
                left: around.origin.x.into(),
                top: around.origin.y.into(),
                width: around.size.width.into(),
                height: around.size.height.into(),
            },
            width,
            height,
            f32::from(window.viewport_size().width),
            f32::from(window.viewport_size().height),
        );
        let offset = point(px(left), px(top)) - bounds.origin;
        let child = &mut self.child;
        window.with_element_offset(offset, |window| child.prepaint(window, cx));
        true
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        drawn: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *drawn {
            self.child.paint(window, cx);
        }
    }
}
