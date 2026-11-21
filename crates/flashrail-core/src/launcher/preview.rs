//! The file preview strip: a glance inside the file row the selection rests on.
//!
//! v0.4.8's `FilePreview.svelte` was mounted beside the list while the selected row was a file.
//! A change of file waits [`SETTLE`] of a still selection before the file is read, so arrowing
//! through a list opens nothing on the way; an answer for a file no longer looked at is dropped;
//! a failure or a file with nothing worth showing leaves the strip empty; the strip takes no
//! room until something has been shown since the selection reached a file, and keeps it after.
//! Leaving the files, or a hide, lets go of every look held. Natively the strip lays over the
//! list's right-hand columns rather than narrowing it, so nothing in the list moves.

use std::time::Duration;

use crate::launcher::rows::Row;
use crate::previews::Look;

/// How long the selection rests on a file before the file is read.
pub const SETTLE: Duration = Duration::from_millis(90);

/// The strip's width, its inset round what it shows, and its distance from the list's edges.
pub const WIDTH: f32 = 280.0;
pub const INSET: f32 = 12.0;
pub const EDGE: f32 = 4.0;

/// A text look's size and line, in logical pixels: `--text-micro` at a line of 1.5.
pub const TEXT_SIZE: f32 = 10.0;
pub const TEXT_LINE: f32 = 15.0;

/// How many columns a tab runs to, as a `pre` lays it out.
pub const TAB: usize = 8;

/// The file a selected `row` would show: its path, for a file row.
pub fn path_of(row: Option<&Row>) -> Option<&str> {
    row.filter(|row| row.mode == "file")
        .map(|row| row.target.as_str())
}

/// What a look shows, read out of the brain's answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    /// The first of a text file, as its lines.
    Text(Vec<String>),
    /// A picture, as the file's bytes, in `format`.
    Picture { format: Format, bytes: Vec<u8> },
}

/// A picture's encoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
    Gif,
    Webp,
    Bmp,
}

/// What `look` shows: a picture's data URI decoded, a text's lines with their tabs laid out;
/// nothing for a look that says neither.
pub fn seen(look: &Look) -> Option<Seen> {
    match look.kind {
        "text" => Some(Seen::Text(lines(&look.body))),
        "image" => {
            use base64::Engine;
            let (head, data) = look.body.strip_prefix("data:")?.split_once(";base64,")?;
            let format = match head {
                "image/png" => Format::Png,
                "image/jpeg" => Format::Jpeg,
                "image/gif" => Format::Gif,
                "image/webp" => Format::Webp,
                "image/bmp" => Format::Bmp,
                _ => return None,
            };
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(data)
                .ok()?;
            Some(Seen::Picture { format, bytes })
        }
        _ => None,
    }
}

/// `text` as a `pre` lays it out: one entry per line, a tab running to the next stop.
pub fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|line| {
            let mut out = String::with_capacity(line.len());
            let mut column = 0;
            for c in line.chars() {
                if c == '\t' {
                    let to = TAB - column % TAB;
                    out.push_str(&" ".repeat(to));
                    column += to;
                } else {
                    out.push(c);
                    column += 1;
                }
            }
            out
        })
        .collect()
}

/// What a change of the selection asks of the launcher.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Nothing to do.
    Stay,
    /// Wait [`SETTLE`], then hand this number to [`Strip::settled`].
    Wait(u64),
    /// The selection left the files: every look held is let go.
    Forget,
}

/// The strip's state: the file the selection is on, the file last read, the wait running, what
/// was found (a [`Seen`], or what a presenter made of one), and whether anything has been shown
/// since the selection reached a file.
#[derive(Clone, Debug)]
pub struct Strip<L = Seen> {
    wanted: Option<String>,
    looking_at: String,
    waits: u64,
    look: Option<L>,
    shown: bool,
}

impl<L> Default for Strip<L> {
    fn default() -> Self {
        Strip {
            wanted: None,
            looking_at: String::new(),
            waits: 0,
            look: None,
            shown: false,
        }
    }
}

impl<L> Strip<L> {
    /// The selection is now on `path`'s file, or on no file.
    pub fn select(&mut self, path: Option<&str>) -> Step {
        if path == self.wanted.as_deref() {
            return Step::Stay;
        }
        // Any wait running is for a file no longer selected.
        self.waits += 1;
        let Some(path) = path else {
            *self = Strip {
                waits: self.waits,
                ..Strip::default()
            };
            return Step::Forget;
        };
        self.wanted = Some(path.to_string());
        if path.is_empty() {
            self.look = None;
            self.looking_at.clear();
            return Step::Stay;
        }
        if path == self.looking_at {
            return Step::Stay;
        }
        Step::Wait(self.waits)
    }

    /// The wait numbered `wait` ended: the file to read, if the selection is still where it was.
    pub fn settled(&mut self, wait: u64) -> Option<String> {
        if wait != self.waits {
            return None;
        }
        let path = self.wanted.clone().filter(|path| !path.is_empty())?;
        self.looking_at = path.clone();
        Some(path)
    }

    /// The brain answered `path`'s look; whether the strip changed.
    pub fn answered(&mut self, path: &str, found: Result<Option<L>, String>) -> bool {
        if path != self.looking_at || self.wanted.is_none() {
            return false;
        }
        // A file that cannot be read is no message: the strip is empty, as for one with nothing
        // to show.
        self.look = found.ok().flatten();
        self.shown |= self.look.is_some();
        true
    }

    /// The launcher was put away: nothing is held, and the next summon looks again. [`Step::Forget`]
    /// when the selection was on a file.
    pub fn hidden(&mut self) -> Step {
        self.select(None)
    }

    /// What the strip draws: `None` while it takes no room, else what it shows, if anything.
    pub fn drawn(&self) -> Option<Option<&L>> {
        (self.wanted.is_some() && self.shown).then_some(self.look.as_ref())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(body: &str) -> Seen {
        Seen::Text(lines(body))
    }

    /// A file waits for a still selection, is read once, and shows; a move on before the wait
    /// ends reads nothing for the file passed through.
    #[test]
    fn a_file_is_read_once_the_selection_rests_on_it() {
        let mut strip = Strip::default();
        let Step::Wait(first) = strip.select(Some("C:\\a.txt")) else {
            panic!("no wait for the first file");
        };
        let Step::Wait(second) = strip.select(Some("C:\\b.txt")) else {
            panic!("no wait for the second file");
        };
        assert_eq!(strip.settled(first), None, "a file passed through was read");
        assert_eq!(strip.settled(second).as_deref(), Some("C:\\b.txt"));
        assert_eq!(
            strip.drawn(),
            None,
            "the strip took room before it showed anything"
        );
        assert!(strip.answered("C:\\b.txt", Ok(Some(text("one")))));
        assert_eq!(strip.drawn(), Some(Some(&text("one"))));
        assert_eq!(strip.select(Some("C:\\b.txt")), Step::Stay);
    }

    /// An answer for a file no longer looked at is dropped; once something was shown, a file
    /// with nothing to show leaves the strip in place and empty; leaving the files forgets it.
    #[test]
    fn a_late_answer_is_dropped_and_leaving_the_files_forgets() {
        let mut strip = Strip::default();
        let Step::Wait(wait) = strip.select(Some("a")) else {
            panic!("no wait");
        };
        strip.settled(wait);
        assert!(strip.answered("a", Ok(Some(text("a")))));
        let Step::Wait(wait) = strip.select(Some("b")) else {
            panic!("no wait");
        };
        assert!(
            !strip.answered("x", Ok(Some(text("x")))),
            "an answer for another file was taken"
        );
        assert_eq!(
            strip.drawn(),
            Some(Some(&text("a"))),
            "the last look went before the next one came"
        );
        strip.settled(wait);
        assert!(strip.answered("b", Err("denied".into())));
        assert_eq!(
            strip.drawn(),
            Some(None),
            "an unreadable file did not empty the strip"
        );
        assert_eq!(strip.select(None), Step::Forget);
        assert_eq!(strip.drawn(), None);
        assert!(!strip.answered("b", Ok(Some(text("b")))));
        // Back on a file: the strip takes no room until it shows something again.
        let Step::Wait(wait) = strip.select(Some("b")) else {
            panic!("no wait after leaving");
        };
        strip.settled(wait);
        assert!(strip.answered("b", Ok(None)));
        assert_eq!(strip.drawn(), None);
    }

    /// A hide lets go of everything, and the same file selected at the next summon is read
    /// again.
    #[test]
    fn a_hide_forgets_and_the_next_summon_looks_again() {
        let mut strip = Strip::default();
        let Step::Wait(wait) = strip.select(Some("a")) else {
            panic!("no wait");
        };
        strip.settled(wait);
        strip.answered("a", Ok(Some(text("a"))));
        assert_eq!(strip.hidden(), Step::Forget);
        assert_eq!(strip.drawn(), None);
        assert_eq!(strip.hidden(), Step::Stay, "a second hide forgot again");
        assert!(matches!(strip.select(Some("a")), Step::Wait(_)));
    }

    /// A picture's data URI comes back as its bytes and format; a text's tabs run to the next
    /// stop of eight.
    #[test]
    fn a_look_is_read_into_what_it_shows() {
        let picture = Look {
            kind: "image",
            body: "data:image/png;base64,iVBORw0K".into(),
            more: false,
        };
        assert_eq!(
            seen(&picture),
            Some(Seen::Picture {
                format: Format::Png,
                bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a],
            })
        );
        let words = Look {
            kind: "text",
            body: "a\tb\r\n\tc".into(),
            more: true,
        };
        assert_eq!(
            seen(&words),
            Some(Seen::Text(vec![
                format!("a{}b", " ".repeat(7)),
                format!("{}c", " ".repeat(8)),
            ]))
        );
        let odd = Look {
            kind: "image",
            body: "data:image/tiff;base64,AAAA".into(),
            more: false,
        };
        assert_eq!(seen(&odd), None);
    }

    /// Only a file row has a file to show.
    #[test]
    fn only_a_file_row_is_previewed() {
        let file = Row {
            mode: "file".into(),
            target: "C:\\a.txt".into(),
            ..Row::default()
        };
        let app = Row {
            mode: "app".into(),
            target: "C:\\a.exe".into(),
            ..Row::default()
        };
        assert_eq!(path_of(Some(&file)), Some("C:\\a.txt"));
        assert_eq!(path_of(Some(&app)), None);
        assert_eq!(path_of(None), None);
    }
}
