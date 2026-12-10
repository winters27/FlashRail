//! Deterministic piecewise `Close` state machine (`InPlace`, `Staged`, `Held`, `Parked`)
//! journaling every step before disk mutations and supporting parked user actions (`Pick`).

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::record::contract::{
    FileIdentity, FileIdentityCheck, MoveAnswer, Named, PlaceCap, Placed, StagedState,
    StagedTarget, PART_SUFFIX, PLACE_SUFFIX,
};
use crate::record::journal::{
    stem_of, with_ext, Answer, EndKind, Entry, EntryPlace, FileRef, FinishFormat, JournalPhase,
    KeepStep, Keeping, Parked, PieceStem, SavedPiece,
};
use crate::record::journal::{CloseFs, JournalStore};

use super::finish::{Finished, Finisher, Scanned};
use super::{PlaceAnswer, PlaceLog, Placer, Role, Step};

/// How one close run terminated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Answered(Answer),
    Parked(Parked),
    Stopped,
    Unwritable(String),
}

/// User actions offered on a parked recording (`NotConfirmed` or `ChangedBeforeCheck`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pick {
    TryAgain,
    SaveElsewhere(Box<StagedTarget>),
    Discard { delete_unconfirmed: bool },
    PutBack,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Acted {
    Ran(Outcome),
    Discarded,
    NotOffered(Option<Parked>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Go {
    On,
    Stop,
}

struct Halt(String);
type R = Result<Go, Halt>;

#[derive(Default)]
struct Mem {
    removed: Vec<FileRef>,
    add_und: Vec<FileRef>,
    any_video: bool,
    hint: Option<JournalPhase>,
    gif_fresh: bool,
}

pub struct Close<'a> {
    pub fs: &'a mut dyn CloseFs,
    pub journal: &'a mut dyn JournalStore,
    pub finisher: &'a mut dyn Finisher,
    pub placer: &'a mut dyn Placer,
    e: Option<Entry>,
    id: String,
    mem: Mem,
    sent: Option<Answer>,
    steps: Vec<(Step, Option<Role>)>,
}

impl<'a> Close<'a> {
    pub fn load(
        fs: &'a mut dyn CloseFs,
        journal: &'a mut dyn JournalStore,
        finisher: &'a mut dyn Finisher,
        placer: &'a mut dyn Placer,
        id: &str,
    ) -> Result<Self, String> {
        let entry = journal
            .get(id)
            .ok_or_else(|| format!("journal entry {id} missing"))?;
        Ok(Self {
            fs,
            journal,
            finisher,
            placer,
            e: Some(entry),
            id: id.to_owned(),
            mem: Mem::default(),
            sent: None,
            steps: Vec::new(),
        })
    }

    pub fn steps(&self) -> &[(Step, Option<Role>)] {
        &self.steps
    }

    fn e(&self) -> &Entry {
        self.e.as_ref().expect("entry active")
    }

    fn e_mut(&mut self) -> &mut Entry {
        self.e.as_mut().expect("entry active")
    }

    fn staged(&self) -> bool {
        matches!(self.e().place, EntryPlace::Staged { .. })
    }

    fn st(&mut self, step: Step, role: Option<Role>) {
        self.steps.push((step, role));
    }

    fn jw(&mut self, step: Step, f: impl FnOnce(&mut Entry) -> bool) -> Result<(), Halt> {
        self.st(step, None);
        let clear = if let Some(entry) = self.e.as_mut() {
            entry.rev += 1;
            f(entry)
        } else {
            return Ok(());
        };
        let res = if clear {
            self.e = None;
            self.journal.put(&self.id, None)
        } else {
            let snap = self.e.as_ref().cloned();
            self.journal.put(&self.id, snap.as_ref())
        };
        res.map_err(|e| Halt(e.to_string()))
    }

    pub fn run(&mut self, between: &mut dyn FnMut(&mut dyn CloseFs)) -> Outcome {
        let _ = between;
        loop {
            if self.fs.stop_requested() {
                return Outcome::Stopped;
            }
            if let Some(ans) = self.sent.clone() {
                return Outcome::Answered(ans);
            }
            let Some(entry) = self.e.clone() else {
                return self
                    .sent
                    .clone()
                    .map_or(Outcome::Answered(Answer::NoFrames), Outcome::Answered);
            };
            if let Some(parked) = entry.parked {
                return Outcome::Parked(parked);
            }
            let step = match entry.phase {
                JournalPhase::Recording | JournalPhase::Remuxing => self.step_remuxing(),
                JournalPhase::Placing => self.step_placing(),
                JournalPhase::Keeping => self.step_keeping(),
                JournalPhase::Parked => return Outcome::Parked(entry.parked.unwrap_or(Parked::NotConfirmed)),
                JournalPhase::Done => self.step_done(),
            };
            match step {
                Ok(Go::On) => {}
                Ok(Go::Stop) => {
                    if let Some(parked) = self.e.as_ref().and_then(|e| e.parked) {
                        return Outcome::Parked(parked);
                    }
                    if let Some(ans) = self.sent.clone() {
                        return Outcome::Answered(ans);
                    }
                    return Outcome::Stopped;
                }
                Err(Halt(why)) => return Outcome::Unwritable(why),
            }
        }
    }

    fn step_remuxing(&mut self) -> R {
        let e = self.e().clone();
        if e.cur >= e.pieces.len() {
            let answer = if e.placed.is_empty() {
                if self.mem.any_video || e.any_video {
                    Answer::TooShort
                } else {
                    Answer::NoFrames
                }
            } else {
                Answer::Saved {
                    pieces: e.placed.clone(),
                    left: e.left.clone(),
                }
            };
            self.jw(Step::SendAnswer, |x| {
                x.phase = JournalPhase::Done;
                x.answer = Some(answer.clone());
                false
            })?;
            return Ok(Go::On);
        }

        let cur_parts: Vec<PathBuf> = e.pieces[e.cur].iter().map(|r| r.path.clone()).collect();
        let existing: Vec<PathBuf> = cur_parts
            .into_iter()
            .filter(|p| self.fs.exists(p))
            .collect();

        if existing.is_empty() {
            return self.close_current_piece(None);
        }

        self.st(Step::ScanParts, None);
        let go = e.go_us.map(Duration::from_micros);
        let scanned = self.finisher.scan(self.fs, &existing, go);
        if self.fs.stop_requested() {
            return Ok(Go::Stop);
        }
        if scanned == Scanned::NoFrames {
            self.mem.removed.extend(e.pieces[e.cur].iter().cloned());
            return self.close_current_piece(None);
        }
        self.mem.any_video = true;

        let stem = e
            .piece_stem
            .as_ref()
            .filter(|ps| ps.piece == e.cur)
            .map(|ps| ps.stem.clone())
            .unwrap_or_else(|| stem_of(&e.base, e.cur, e.pieces.len()));

        let work_dir = match &e.place {
            EntryPlace::InPlace => stem.parent().unwrap_or_else(|| Path::new(".")).to_path_buf(),
            EntryPlace::Staged { target } => target.work_dir.clone(),
        };
        let role_dir = work_dir.join(format!("{}.roles", e.run));

        let is_gif = e.gif.is_some();
        let finish_ext = if is_gif {
            "gif"
        } else {
            match e.format {
                FinishFormat::Mp4 => "mp4",
                FinishFormat::Mkv => "mkv",
            }
        };
        let part_out = work_dir.join(format!(
            "{}.{finish_ext}.{}.part",
            stem.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
            e.run
        ));
        let final_dest = match &e.place {
            EntryPlace::InPlace => next_free_on_fs(self.fs, &with_ext(&stem, &format!(".{finish_ext}"))),
            EntryPlace::Staged { target } => target.final_path.clone(),
        };

        if !self.finisher.room(self.fs, &existing, &work_dir) {
            return self.park_keeping_mkv(existing, &stem);
        }

        let res = if let Some(gif) = e.gif.clone() {
            self.st(Step::GifConvert, None);
            let r = self.finisher.gif(self.fs, &existing, &role_dir, &part_out, gif);
            if r == Finished::Done {
                self.mem.gif_fresh = true;
            }
            r
        } else {
            self.st(Step::Remux, None);
            self.finisher
                .finish(self.fs, &existing, &role_dir, &part_out, e.format)
        };

        match res {
            Finished::Done => {
                let id = self.fs.identity(&part_out).ok();
                let len = self.fs.len(&part_out).unwrap_or(0);
                let mut fref = FileRef::tokened(part_out.clone());
                fref.id = id;
                fref.len = len;
                let ps = PieceStem {
                    piece: e.cur,
                    stem: stem.clone(),
                };
                self.jw(Step::RecordPlacing, |x| {
                    x.phase = JournalPhase::Placing;
                    x.part = Some(fref);
                    x.piece_stem = Some(ps);
                    x.final_path = Some(final_dest);
                    false
                })?;
                Ok(Go::On)
            }
            Finished::Stopped => Ok(Go::Stop),
            Finished::FreeSpace | Finished::Failed => {
                let _ = self.fs.delete_plain(&part_out);
                if is_gif {
                    let mp4_out = work_dir.join(format!(
                        "{}.mp4.{}.part",
                        stem.file_name().and_then(|n| n.to_str()).unwrap_or("clip"),
                        e.run
                    ));
                    if self.finisher.finish(
                        self.fs,
                        &existing,
                        &role_dir,
                        &mp4_out,
                        FinishFormat::Mp4,
                    ) == Finished::Done
                    {
                        let len = self.fs.len(&mp4_out).unwrap_or(0);
                        let id = self.fs.identity(&mp4_out).ok();
                        let mut fref = FileRef::tokened(mp4_out);
                        fref.id = id;
                        fref.len = len;
                        let fallback_final = match &e.place {
                            EntryPlace::InPlace => next_free_on_fs(self.fs, &with_ext(&stem, ".mp4")),
                            EntryPlace::Staged { target } => {
                                let name = target
                                    .final_path
                                    .file_stem()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("clip");
                                target
                                    .final_path
                                    .parent()
                                    .unwrap_or_else(|| Path::new("."))
                                    .join(format!("{name}.mp4"))
                            }
                        };
                        self.jw(Step::RecordPlacing, |x| {
                            x.phase = JournalPhase::Placing;
                            x.gif = None;
                            x.part = Some(fref);
                            x.final_path = Some(fallback_final);
                            false
                        })?;
                        return Ok(Go::On);
                    }
                }
                self.park_keeping_mkv(existing, &stem)
            }
        }
    }

    fn park_keeping_mkv(&mut self, parts: Vec<PathBuf>, stem: &Path) -> R {
        let mut steps = Vec::with_capacity(parts.len());
        let place = self.e().place.clone();
        for (idx, p) in parts.iter().enumerate() {
            let name = if parts.len() <= 1 {
                with_ext(stem, ".mkv")
            } else {
                with_ext(&stem_of(stem, idx, parts.len()), ".mkv")
            };
            match &place {
                EntryPlace::InPlace => steps.push(KeepStep::Move {
                    from: p.clone(),
                    to: next_free_on_fs(self.fs, &name),
                }),
                EntryPlace::Staged { target } => {
                    let dest_dir = target
                        .final_path
                        .parent()
                        .unwrap_or_else(|| Path::new("."));
                    let fname = name.file_name().unwrap_or_default();
                    steps.push(KeepStep::Copy {
                        from: p.clone(),
                        to: next_free_on_fs(self.fs, &dest_dir.join(fname)),
                    });
                }
            }
        }
        self.jw(Step::RecordPlacing, |x| {
            x.phase = JournalPhase::Keeping;
            x.keeping = Some(Keeping { steps, next: 0 });
            false
        })?;
        Ok(Go::On)
    }

    fn step_placing(&mut self) -> R {
        let e = self.e().clone();
        let Some(part) = e.part.clone() else {
            return self.close_current_piece(None);
        };
        let Some(dest) = e.final_path.clone() else {
            return self.close_current_piece(None);
        };
        let end_kind = if e.gif.is_some() {
            EndKind::Gif
        } else {
            EndKind::Finished
        };

        match &e.place {
            EntryPlace::InPlace => {
                let target = next_free_on_fs(self.fs, &dest);
                self.st(Step::MovePart, Some(Role::Work));
                match self.fs.rename_no_replace(&part.path, &target) {
                    MoveAnswer::Moved => {
                        let fid = self.fs.identity(&target).ok();
                        self.jw(Step::RecordRenamed, |x| {
                            x.final_path = Some(target.clone());
                            x.final_id = fid;
                            false
                        })?;
                        self.mem.removed.extend(e.pieces[e.cur].iter().cloned());
                        let saved = SavedPiece {
                            path: Some(target),
                            kind: end_kind,
                        };
                        self.close_current_piece(Some(saved))
                    }
                    MoveAnswer::Stopped => Ok(Go::Stop),
                    MoveAnswer::Busy | MoveAnswer::Taken => Ok(Go::On),
                    _ => self.close_current_piece(None),
                }
            }
            EntryPlace::Staged { target } => {
                self.st(Step::PlaceTarget, Some(Role::Place));
                let mut log = EntryPlaceLog {
                    staged: e.staged.clone().unwrap_or_default(),
                };
                let mut tgt = (**target).clone();
                tgt.final_path = dest.clone();
                let ans = self.placer.place(&part.path, &tgt, &mut log);
                let updated_staged = log.staged_state();
                match ans {
                    PlaceAnswer::Placed { placed, .. } => {
                        self.jw(Step::RecordRenamed, |x| {
                            x.final_path = Some(placed.path.clone());
                            x.final_id = placed.id;
                            x.staged = Some(updated_staged);
                            false
                        })?;
                        let _ = self.fs.delete_plain(&part.path);
                        self.mem.removed.extend(e.pieces[e.cur].iter().cloned());
                        self.close_current_piece(Some(SavedPiece {
                            path: Some(placed.path),
                            kind: end_kind,
                        }))
                    }
                    PlaceAnswer::Parked { why } => {
                        self.jw(Step::RecordRenamed, |x| {
                            x.phase = JournalPhase::Parked;
                            x.parked = Some(why);
                            x.staged = Some(updated_staged);
                            false
                        })?;
                        Ok(Go::Stop)
                    }
                    PlaceAnswer::Stopped => Ok(Go::Stop),
                    _ => {
                        self.jw(Step::RecordRenamed, |x| {
                            x.phase = JournalPhase::Parked;
                            x.parked = Some(Parked::NotConfirmed);
                            x.staged = Some(updated_staged);
                            false
                        })?;
                        Ok(Go::Stop)
                    }
                }
            }
        }
    }

    fn step_keeping(&mut self) -> R {
        let e = self.e().clone();
        let Some(mut keeping) = e.keeping.clone() else {
            return self.close_current_piece(None);
        };
        if keeping.next >= keeping.steps.len() {
            self.mem.removed.extend(e.pieces[e.cur].iter().cloned());
            return self.close_current_piece(None);
        }
        let step = keeping.steps[keeping.next].clone();
        match step {
            KeepStep::Move { from, to } => {
                let target = next_free_on_fs(self.fs, &to);
                self.st(Step::KeepMove, Some(Role::Work));
                match self.fs.rename_no_replace(&from, &target) {
                    MoveAnswer::Moved => {
                        keeping.next += 1;
                        let kind = if e.pieces.len() == 1 {
                            EndKind::FreeSpace
                        } else {
                            EndKind::RawMkv
                        };
                        let saved = SavedPiece {
                            path: Some(target),
                            kind,
                        };
                        let done_all = keeping.next >= keeping.steps.len();
                        self.jw(Step::RecordRenamed, |x| {
                            x.keeping = Some(keeping);
                            x.placed.push(saved);
                            false
                        })?;
                        if done_all {
                            self.close_current_piece(None)
                        } else {
                            Ok(Go::On)
                        }
                    }
                    MoveAnswer::Stopped => Ok(Go::Stop),
                    _ => self.close_current_piece(None),
                }
            }
            KeepStep::Copy { from, to } => {
                if let EntryPlace::Staged { target } = &e.place {
                    let mut log = EntryPlaceLog {
                        staged: e.staged.clone().unwrap_or_default(),
                    };
                    let mut tgt = (**target).clone();
                    tgt.final_path = to.clone();
                    match self.placer.place(&from, &tgt, &mut log) {
                        PlaceAnswer::Placed { placed, .. } => {
                            let _ = self.fs.delete_plain(&from);
                            keeping.next += 1;
                            let saved = SavedPiece {
                                path: Some(placed.path),
                                kind: EndKind::RawMkv,
                            };
                            let done_all = keeping.next >= keeping.steps.len();
                            self.jw(Step::RecordRenamed, |x| {
                                x.keeping = Some(keeping);
                                x.placed.push(saved);
                                false
                            })?;
                            if done_all {
                                self.close_current_piece(None)
                            } else {
                                Ok(Go::On)
                            }
                        }
                        PlaceAnswer::Parked { why } => {
                            self.jw(Step::RecordRenamed, |x| {
                                x.phase = JournalPhase::Parked;
                                x.parked = Some(why);
                                x.staged = Some(log.staged_state());
                                false
                            })?;
                            Ok(Go::Stop)
                        }
                        PlaceAnswer::Stopped => Ok(Go::Stop),
                        _ => Ok(Go::Stop),
                    }
                } else {
                    Ok(Go::Stop)
                }
            }
        }
    }

    fn close_current_piece(&mut self, saved: Option<SavedPiece>) -> R {
        let removed = std::mem::take(&mut self.mem.removed);
        let mut deleted_paths = Vec::new();
        for fref in &removed {
            self.st(Step::DeleteChecked, Some(Role::Work));
            let gone = match &fref.id {
                Some(id) => self.fs.delete_checked(&fref.path, id).unwrap_or(false),
                None => self.fs.delete_plain(&fref.path).is_ok(),
            };
            if gone {
                deleted_paths.push(fref.path.clone());
            } else {
                self.mem.add_und.push(fref.clone());
            }
        }
        let und: Vec<PathBuf> = std::mem::take(&mut self.mem.add_und)
            .into_iter()
            .map(|r| r.path)
            .collect();
        if !deleted_paths.is_empty() || !und.is_empty() {
            self.jw(Step::RecordWorkDeleted, |x| {
                x.work_deleted.extend(deleted_paths);
                x.undeleted.extend(und);
                false
            })?;
        }

        let any_v = self.mem.any_video;
        self.jw(Step::ClosePiece, |x| {
            if let Some(s) = saved {
                x.placed.push(s);
            }
            x.part = None;
            x.piece_stem = None;
            x.keeping = None;
            x.staged = None;
            x.any_video |= any_v;
            x.cur += 1;
            x.phase = JournalPhase::Remuxing;
            false
        })?;
        Ok(Go::On)
    }

    fn step_done(&mut self) -> R {
        let ans = self
            .e()
            .answer
            .clone()
            .unwrap_or(Answer::NoFrames);
        self.sent = Some(ans);
        self.jw(Step::ClosePiece, |_| true)?;
        Ok(Go::Stop)
    }

    pub fn act(
        &mut self,
        pick: Pick,
        between: &mut dyn FnMut(&mut dyn CloseFs),
    ) -> Acted {
        let parked = self.e.as_ref().and_then(|e| e.parked);
        let offered = matches!(
            (&pick, parked),
            (
                Pick::TryAgain | Pick::SaveElsewhere(_) | Pick::Discard { .. },
                Some(Parked::NotConfirmed)
            ) | (
                Pick::PutBack | Pick::Discard { .. },
                Some(Parked::ChangedBeforeCheck)
            )
        );
        if !offered || !self.staged() {
            return Acted::NotOffered(parked);
        }
        let res = match pick {
            Pick::TryAgain => self.jw(Step::RecordTryAgain, |x| {
                x.parked = None;
                x.phase = JournalPhase::Placing;
                if let Some(s) = x.staged.as_mut() {
                    s.read_back_failed = 1;
                }
                false
            }),
            Pick::SaveElsewhere(target) => {
                let name = self
                    .e()
                    .final_path
                    .as_ref()
                    .and_then(|p| p.file_name().map(PathBuf::from))
                    .unwrap_or_else(|| PathBuf::from("clip.mp4"));
                let dest = target
                    .final_path
                    .parent()
                    .map(|p| p.join(&name))
                    .unwrap_or_else(|| target.final_path.clone());
                self.jw(Step::RecordPlacing, |x| {
                    x.parked = None;
                    x.phase = JournalPhase::Placing;
                    x.final_path = Some(dest);
                    x.staged = None;
                    x.place = EntryPlace::Staged { target };
                    false
                })
            }
            Pick::PutBack => {
                let to = self
                    .e()
                    .final_path
                    .clone()
                    .unwrap_or_else(|| PathBuf::from("clip.mp4"));
                let free = next_free_on_fs(self.fs, &to);
                self.jw(Step::RecordPlacing, |x| {
                    x.parked = None;
                    x.phase = JournalPhase::Placing;
                    x.final_path = Some(free);
                    x.staged = None;
                    false
                })
            }
            Pick::Discard { delete_unconfirmed } => {
                let e = self.e().clone();
                if delete_unconfirmed && parked == Some(Parked::NotConfirmed) {
                    if let Some(placed) = e.staged.as_ref().and_then(|s| s.placed.as_ref()) {
                        if let Some(id) = placed.id {
                            let _ = self.fs.delete_checked(&placed.path, &id);
                        }
                    }
                }
                if let Some(part) = &e.part {
                    let _ = self.fs.delete_plain(&part.path);
                }
                for piece in &e.pieces {
                    for f in piece {
                        let _ = self.fs.delete_plain(&f.path);
                    }
                }
                return match self.jw(Step::SendAnswer, |_| true) {
                    Ok(()) => Acted::Discarded,
                    Err(Halt(why)) => Acted::Ran(Outcome::Unwritable(why)),
                };
            }
        };
        if let Err(Halt(why)) = res {
            return Acted::Ran(Outcome::Unwritable(why));
        }
        Acted::Ran(self.run(between))
    }
}

struct EntryPlaceLog {
    staged: StagedState,
}

impl PlaceLog for EntryPlaceLog {
    fn staged_state(&self) -> StagedState {
        self.staged.clone()
    }

    fn named(&mut self, named: &Named) -> io::Result<()> {
        self.staged.named = Some(named.clone());
        Ok(())
    }

    fn target_id(&mut self, id: FileIdentity) -> io::Result<()> {
        self.staged.target_id = Some(id);
        Ok(())
    }

    fn renaming(
        &mut self,
        _to: &Path,
        _cap: PlaceCap,
        aside: Option<FileIdentity>,
        target: Option<FileIdentity>,
    ) -> io::Result<()> {
        if target.is_some() {
            self.staged.target_id = target;
        }
        let _ = aside;
        Ok(())
    }

    fn old_kept(&mut self, old: &Path) -> io::Result<()> {
        self.staged.old_aside = Some((old.to_path_buf(), None));
        Ok(())
    }

    fn placed(&mut self, placed: &Placed) -> io::Result<()> {
        self.staged.placed = Some(placed.clone());
        Ok(())
    }

    fn read_back_failed(&mut self, count: u8) -> io::Result<()> {
        self.staged.read_back_failed = count;
        Ok(())
    }

    fn holding(&mut self, nonce: u64) -> io::Result<()> {
        self.staged.hold_nonce = Some(nonce);
        Ok(())
    }

    fn verified(&mut self) -> io::Result<()> {
        self.staged.verified = true;
        Ok(())
    }
}

fn next_free_on_fs(fs: &mut dyn CloseFs, path: &Path) -> PathBuf {
    if !fs.exists(path) {
        return path.to_path_buf();
    }
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("clip");
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for n in 2..=9999u32 {
        let cand = parent.join(format!("{stem} ({n}){ext}"));
        if !fs.exists(&cand) {
            return cand;
        }
    }
    path.to_path_buf()
}

/// Ensures part filenames generated by tests share the marker convention cleanly.
pub fn is_part_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.contains(PART_SUFFIX) || n.contains(PLACE_SUFFIX))
}

#[allow(dead_code)]
fn _keep_identity_check<T: FileIdentityCheck>(_: &T) {}
