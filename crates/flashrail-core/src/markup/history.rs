//! Undo and redo history for canvas annotations and crop operations.

use serde::{Deserialize, Serialize};

use super::{edit, Annotation};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum EditOp {
    Add { index: usize, annotation: Annotation },
    Delete { index: usize, annotation: Annotation },
    Move { index: usize, dx: f32, dy: f32 },
    Clear { annotations: Vec<Annotation> },
    Crop { before: (i32, i32, i32, i32), after: (i32, i32, i32, i32) },
}

#[derive(Clone, Copy, PartialEq)]
enum Way {
    Forward,
    Backward,
}

fn reinsert(marks: &mut Vec<Annotation>, index: usize, mark: &Annotation) {
    marks.insert(index.min(marks.len()), mark.clone());
}

fn take_out(marks: &mut Vec<Annotation>, index: usize) {
    if index < marks.len() {
        marks.remove(index);
    }
}

impl EditOp {
    fn play(&self, marks: &mut Vec<Annotation>, way: Way) {
        let forward = way == Way::Forward;
        match self {
            EditOp::Add { index, annotation } if forward => reinsert(marks, *index, annotation),
            EditOp::Add { index, .. } => take_out(marks, *index),
            EditOp::Delete { index, .. } if forward => take_out(marks, *index),
            EditOp::Delete { index, annotation } => reinsert(marks, *index, annotation),
            EditOp::Move { index, dx, dy } => {
                let sign = if forward { 1.0 } else { -1.0 };
                if let Some(mark) = marks.get_mut(*index) {
                    edit::translate(mark, sign * dx, sign * dy);
                }
            }
            EditOp::Clear { .. } if forward => marks.clear(),
            EditOp::Clear { annotations } => marks.clone_from(annotations),
            EditOp::Crop { .. } => {}
        }
    }

    fn is_work(&self) -> bool {
        match self {
            EditOp::Clear { annotations } => !annotations.is_empty(),
            _ => true,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct History {
    done: Vec<EditOp>,
    undone: Vec<EditOp>,
}

impl History {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, op: EditOp) {
        self.undone.clear();
        self.done.push(op);
    }

    pub fn can_undo(&self) -> bool {
        !self.done.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.undone.is_empty()
    }

    pub fn undo_count(&self) -> usize {
        self.done.len()
    }

    pub fn redo_count(&self) -> usize {
        self.undone.len()
    }

    pub fn holds_recoverable_work(&self) -> bool {
        self.done.iter().chain(&self.undone).any(EditOp::is_work)
    }

    pub fn undo(&mut self, annotations: &mut Vec<Annotation>) -> Option<EditOp> {
        Self::shift(&mut self.done, &mut self.undone, annotations, Way::Backward)
    }

    pub fn redo(&mut self, annotations: &mut Vec<Annotation>) -> Option<EditOp> {
        Self::shift(&mut self.undone, &mut self.done, annotations, Way::Forward)
    }

    fn shift(
        from: &mut Vec<EditOp>,
        to: &mut Vec<EditOp>,
        marks: &mut Vec<Annotation>,
        way: Way,
    ) -> Option<EditOp> {
        let op = from.pop()?;
        op.play(marks, way);
        to.push(op.clone());
        Some(op)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Point2, Rgba, Stroke};
    use super::*;

    fn at(x: f32, y: f32) -> Point2 {
        Point2::new(x, y)
    }

    fn scribble(x: f32) -> Annotation {
        Annotation::pen(Stroke::default(), at(x, x))
    }

    fn label(words: &str) -> Annotation {
        Annotation::text(Rgba::RED, at(0.0, 0.0), words)
    }

    fn draw(log: &mut History, marks: &mut Vec<Annotation>, mark: Annotation) {
        marks.push(mark.clone());
        log.record(EditOp::Add {
            index: marks.len() - 1,
            annotation: mark,
        });
    }

    #[test]
    fn drawn_marks_undo_and_redo_in_order() {
        let mut log = History::new();
        let mut marks = Vec::new();
        draw(&mut log, &mut marks, scribble(1.0));
        draw(&mut log, &mut marks, Annotation::step(Rgba::RED, at(5.0, 5.0), 1));
        assert!(log.undo(&mut marks).is_some());
        assert_eq!(marks, vec![scribble(1.0)]);
        assert!(log.undo(&mut marks).is_some());
        assert!(marks.is_empty());
        assert_eq!(log.undo(&mut marks), None);
        log.redo(&mut marks);
        log.redo(&mut marks);
        assert_eq!(marks.len(), 2);
        assert_eq!(log.redo(&mut marks), None);
        assert!(log.can_undo() && !log.can_redo());
    }

    #[test]
    fn an_undone_delete_returns_to_its_old_slot() {
        let mut log = History::new();
        let mut marks = Vec::new();
        for words in ["one", "two", "three"] {
            draw(&mut log, &mut marks, label(words));
        }
        let gone = marks.remove(1);
        log.record(EditOp::Delete {
            index: 1,
            annotation: gone.clone(),
        });
        log.undo(&mut marks);
        assert_eq!(marks, vec![label("one"), gone, label("three")]);
        log.redo(&mut marks);
        assert_eq!(marks, vec![label("one"), label("three")]);
    }

    #[test]
    fn a_drag_undoes_back_to_the_start_and_redoes_to_the_end() {
        let mut log = History::new();
        let mut marks = Vec::new();
        draw(&mut log, &mut marks, Annotation::step(Rgba::RED, at(10.0, 10.0), 1));
        let start = marks[0].clone();
        edit::translate(&mut marks[0], 30.0, -12.0);
        let end = marks[0].clone();
        log.record(EditOp::Move {
            index: 0,
            dx: 30.0,
            dy: -12.0,
        });
        log.undo(&mut marks);
        assert_eq!(marks[0], start);
        log.redo(&mut marks);
        assert_eq!(marks[0], end);
    }

    #[test]
    fn one_undo_restores_everything_a_clear_wiped() {
        let mut log = History::new();
        let mut marks = Vec::new();
        draw(&mut log, &mut marks, scribble(1.0));
        draw(&mut log, &mut marks, scribble(2.0));
        let wiped = std::mem::take(&mut marks);
        log.record(EditOp::Clear {
            annotations: wiped.clone(),
        });
        log.undo(&mut marks);
        assert_eq!(marks, wiped);
        log.redo(&mut marks);
        assert!(marks.is_empty());
    }

    #[test]
    fn a_new_change_throws_away_the_redo_stack() {
        let mut log = History::new();
        let mut marks = Vec::new();
        draw(&mut log, &mut marks, scribble(1.0));
        log.undo(&mut marks);
        assert!(log.can_redo());
        draw(&mut log, &mut marks, scribble(9.0));
        assert!(!log.can_redo());
        assert_eq!(marks, vec![scribble(9.0)]);
    }

    #[test]
    fn work_counts_on_either_stack() {
        let mut log = History::new();
        let mut marks = Vec::new();
        assert!(!log.holds_recoverable_work());
        draw(&mut log, &mut marks, scribble(1.0));
        assert!(log.holds_recoverable_work());
        log.undo(&mut marks);
        assert!(marks.is_empty());
        assert!(log.holds_recoverable_work());
    }

    #[test]
    fn clearing_an_empty_canvas_is_not_work() {
        let mut log = History::new();
        log.record(EditOp::Clear {
            annotations: Vec::new(),
        });
        assert!(!log.holds_recoverable_work());
        log.record(EditOp::Move {
            index: 0,
            dx: 1.0,
            dy: 0.0,
        });
        assert!(log.holds_recoverable_work());
    }

    #[test]
    fn a_crop_counts_as_work_and_returns_its_rectangles() {
        let mut log = History::new();
        let mut marks: Vec<Annotation> = Vec::new();
        let crop = EditOp::Crop {
            before: (0, 0, 100, 100),
            after: (10, 10, 50, 50),
        };
        log.record(crop.clone());
        assert!(log.holds_recoverable_work());
        assert_eq!(log.undo(&mut marks).as_ref(), Some(&crop));
        assert_eq!(log.redo(&mut marks).as_ref(), Some(&crop));
        assert!(marks.is_empty());
    }
}
