//! The window events the editor reads, as plain data: the subset of a
//! window system's event stream the capture screen and the editor act on.
//! A host (the capture overlay, the detached editor window) translates what
//! its window gives it into these, with positions in device pixels, and hands
//! them to `Overlay::handle_event`.
//!
//! The method names match the keyboard-state types hosts already know
//! (`shift_key`, `control_key`, `alt_key`), so the editor reads modifiers the
//! same way whatever feeds it.

/// A key that is no character: the commands, the cursor keys and every
/// modifier. `Other` is any key the editor has no name for: it still counts
/// as "another key" when an Esc confirmation is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamedKey {
    Escape,
    Enter,
    Backspace,
    Delete,
    Tab,
    Space,
    Shift,
    Control,
    Alt,
    AltGraph,
    Super,
    Meta,
    Hyper,
    Fn,
    FnLock,
    CapsLock,
    NumLock,
    ScrollLock,
    Symbol,
    SymbolLock,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    Home,
    End,
    PageUp,
    PageDown,
    Other,
}

/// A key as the layout reads it: a named key, or the character it types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdKey {
    Named(NamedKey),
    Character(String),
}

/// The modifiers down now. Control is false while Alt is down with it
/// (Ctrl+Alt is AltGr on Windows and types text), which both hosts apply
/// before they build this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
}

impl Mods {
    pub fn shift_key(&self) -> bool {
        self.shift
    }

    pub fn control_key(&self) -> bool {
        self.control
    }

    pub fn alt_key(&self) -> bool {
        self.alt
    }
}

/// An input method's report while the Text tool is typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdIme {
    /// The finished text.
    Commit(String),
    /// Text still being composed.
    Preedit(String),
    Enabled,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdButton {
    Left,
    Right,
    Middle,
}

/// A wheel step along y: notches, or pixels where the device reports them.
/// Positive is up (the content moves down).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EdDelta {
    Lines(f32),
    Pixels(f32),
}

/// One thing that happened to the window.
#[derive(Debug, Clone, PartialEq)]
pub enum EdEvent {
    CloseRequested,
    Redraw,
    /// The window's client size, device pixels.
    Resized(u32, u32),
    /// The window's display scale changed.
    ScaleChanged(f64),
    ModifiersChanged(Mods),
    /// A key went down or up; `text` is what a press types after the
    /// layout, dead keys and modifiers.
    Key {
        key: EdKey,
        text: Option<String>,
        pressed: bool,
    },
    Ime(EdIme),
    /// The pointer, in window device pixels.
    CursorMoved(i32, i32),
    CursorLeft,
    Mouse {
        button: EdButton,
        pressed: bool,
    },
    Wheel(EdDelta),
    /// The window's top left moved, in virtual-screen pixels.
    Moved(i32, i32),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_answer_by_the_names_the_editor_reads() {
        let m = Mods {
            shift: true,
            control: false,
            alt: true,
        };
        assert!(m.shift_key() && !m.control_key() && m.alt_key());
        assert_eq!(
            Mods::default(),
            Mods {
                shift: false,
                control: false,
                alt: false
            }
        );
    }

    #[test]
    fn a_key_is_its_name_or_its_character() {
        assert_eq!(
            EdKey::Named(NamedKey::Escape),
            EdKey::Named(NamedKey::Escape)
        );
        assert_ne!(EdKey::Named(NamedKey::Space), EdKey::Character(" ".into()));
        assert_eq!(EdKey::Character("p".into()), EdKey::Character("p".into()));
    }
}
