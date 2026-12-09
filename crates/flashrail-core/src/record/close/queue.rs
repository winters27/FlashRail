//! Queued closing entrypoints connecting live recordings and parked actions to [`Close`],
//! performing lazy [`WriteFolder`] resolution inside worker execution.

use std::path::PathBuf;

use crate::ffmpeg::VerifiedFfmpeg;
use crate::record::contract::{CancelFlag, ExitFlag, RecId, RunToken, StateDir, StateSub};
use crate::record::journal::{
    saved_notice, Answer, EndKind, EntryLog, EntryPlace, Parked, RealFs, RealJournal,
};
use crate::save::{at_write, WriteFolder};

use super::drive::{Acted, Close, Outcome, Pick};
use super::finish::Finisher;
use super::{NoPlacer, Placer, StagedPlacer};

/// Outcome delivered back to UI / commands when a finish worker finishes or yields to quit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinishAnswer {
    Saved {
        path: PathBuf,
        kind: EndKind,
        more: Option<String>,
    },
    Parked {
        why: Parked,
    },
    Kept {
        words: String,
    },
    TooShort,
    NoFrames,
    Discarded,
}

/// Resolves a destination [`WriteFolder`] at write time inside a worker thread.
pub fn resolve_write_dir(folder: &WriteFolder) -> PathBuf {
    let dir = at_write(folder);
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Runs `Close` for a journal entry using `finisher`, cleaning the journal entry when complete.
pub fn finish(
    state: &StateDir,
    run: RunToken,
    id: &str,
    finisher: &mut dyn Finisher,
    exit: &ExitFlag,
) -> FinishAnswer {
    let jpath = state
        .path()
        .join(StateSub::Journal.folder())
        .join(format!("{run}.json"));
    let Ok(mut journal) = RealJournal::at(jpath) else {
        return FinishAnswer::Kept {
            words: String::from("Kept the recording work file for the next start."),
        };
    };
    let mut fs = RealFs::new(exit);
    let mut placer = StagedPlacer::new(state, exit);
    let mut noop = |_: &mut dyn crate::record::journal::CloseFs| {};
    let Ok(mut close) = Close::load(&mut fs, &mut journal, finisher, &mut placer, id) else {
        return FinishAnswer::NoFrames;
    };
    let outcome = close.run(&mut noop);
    answer_of(outcome, None)
}

/// Runs `Close` for a staged or parked entry on a chosen placer.
pub fn finish_with_placer(
    state: &StateDir,
    run: RunToken,
    id: &str,
    finisher: &mut dyn Finisher,
    placer: &mut dyn Placer,
    exit: &ExitFlag,
) -> FinishAnswer {
    let jpath = state
        .path()
        .join(StateSub::Journal.folder())
        .join(format!("{run}.json"));
    let Ok(mut journal) = RealJournal::at(jpath) else {
        return FinishAnswer::Kept {
            words: String::from("Kept the recording work file for the next start."),
        };
    };
    let mut fs = RealFs::new(exit);
    let mut noop = |_: &mut dyn crate::record::journal::CloseFs| {};
    let Ok(mut close) = Close::load(&mut fs, &mut journal, finisher, placer, id) else {
        return FinishAnswer::NoFrames;
    };
    let outcome = close.run(&mut noop);
    answer_of(outcome, None)
}

/// Finishes an interrupted or parked journal entry using verified FFmpeg.
pub fn finish_parked(
    state: &StateDir,
    run: RunToken,
    id: &str,
    finisher: &mut dyn Finisher,
    exit: &ExitFlag,
) -> (FinishAnswer, Option<EntryPlace>) {
    let jpath = state
        .path()
        .join(StateSub::Journal.folder())
        .join(format!("{run}.json"));
    let Ok(mut journal) = RealJournal::at(jpath) else {
        return (
            FinishAnswer::Kept {
                words: String::from("Kept the recording work file for the next start."),
            },
            None,
        );
    };
    let place = journal.get(id).map(|e| e.place.clone());
    let mut fs = RealFs::new(exit);
    let mut placer = StagedPlacer::new(state, exit);
    let mut noop = |_: &mut dyn crate::record::journal::CloseFs| {};
    let Ok(mut close) = Close::load(&mut fs, &mut journal, finisher, &mut placer, id) else {
        return (FinishAnswer::NoFrames, place);
    };
    let outcome = close.run(&mut noop);
    (answer_of(outcome, None), place)
}

/// Runs a parked entry finish on demand with verified FFmpeg from `ffmpeg_verified`.
pub fn finish_parked_with_ffmpeg(
    state: &StateDir,
    ffmpeg: VerifiedFfmpeg,
    run: RunToken,
    entry: RecId,
    fps: u32,
    kbps: u32,
    exit: &ExitFlag,
    cancel: &CancelFlag,
) -> (FinishAnswer, Option<EntryPlace>) {
    let id = entry.to_string();
    let stop = || exit.is_set();
    let cancelled = || cancel.is_cancelled();
    let scratch = state
        .path()
        .join(StateSub::RecWork.folder())
        .join(format!("{run}.{id}"));
    let mut finisher =
        super::finish::FfmpegFinisher::new(ffmpeg, fps, kbps, scratch, &stop).cancelled_by(&cancelled);
    finish_parked(state, run, &id, &mut finisher, exit)
}

/// Applies the user's parked `Pick` (Try again, Save elsewhere, Put back, Discard).
pub fn apply_pick(
    state: &StateDir,
    run: RunToken,
    id: &str,
    pick: Pick,
    finisher: &mut dyn Finisher,
    exit: &ExitFlag,
) -> Option<FinishAnswer> {
    let jpath = state
        .path()
        .join(StateSub::Journal.folder())
        .join(format!("{run}.json"));
    let mut journal = RealJournal::at(jpath).ok()?;
    let mut fs = RealFs::new(exit);
    let mut placer = StagedPlacer::new(state, exit);
    let mut noop = |_: &mut dyn crate::record::journal::CloseFs| {};
    let mut close = Close::load(&mut fs, &mut journal, finisher, &mut placer, id).ok()?;
    match close.act(pick, &mut noop) {
        Acted::Ran(outcome) => Some(answer_of(outcome, None)),
        Acted::Discarded => Some(FinishAnswer::Discarded),
        Acted::NotOffered(_) => None,
    }
}

pub fn answer_of(outcome: Outcome, fault: Option<&str>) -> FinishAnswer {
    if let Some(msg) = fault {
        return FinishAnswer::Kept {
            words: msg.to_owned(),
        };
    }
    match outcome {
        Outcome::Answered(Answer::Saved { pieces, .. }) => {
            let notice = saved_notice(&pieces);
            if let Some(first) = pieces.into_iter().next() {
                if let Some(path) = first.path {
                    return FinishAnswer::Saved {
                        path,
                        kind: first.kind,
                        more: notice,
                    };
                }
            }
            FinishAnswer::NoFrames
        }
        Outcome::Answered(Answer::TooShort) => FinishAnswer::TooShort,
        Outcome::Answered(Answer::NoFrames) => FinishAnswer::NoFrames,
        Outcome::Answered(Answer::Discarded) => FinishAnswer::Discarded,
        Outcome::Parked(why) => FinishAnswer::Parked { why },
        Outcome::Stopped => FinishAnswer::Kept {
            words: String::from("Kept for the next start so closing completes safely."),
        },
        Outcome::Unwritable(why) => FinishAnswer::Kept {
            words: format!("Could not update journal; recording files kept safely ({why})."),
        },
    }
}

#[allow(dead_code)]
fn _keep_no_placer(_: NoPlacer) {}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::time::Duration;
    use super::*;
    use crate::record::close::finish::{Finished, Scanned};
    use crate::record::journal::{
        CloseFs, Entry, EntryLog, EntryPlace, FileRef, FinishFormat, GifHand, JournalPhase,
        SavedPiece,
    };
    use crate::record::probe_worker::state_at;

    struct CopyFinish;

    impl Finisher for CopyFinish {
        fn room(&mut self, _: &mut dyn CloseFs, _: &[PathBuf], _: &Path) -> bool {
            true
        }
        fn scan(&mut self, _: &mut dyn CloseFs, parts: &[PathBuf], _: Option<Duration>) -> Scanned {
            let bytes: usize = parts
                .iter()
                .map(|p| std::fs::read(p).map_or(0, |b| b.len()))
                .sum();
            if bytes > 0 {
                Scanned::Frames
            } else {
                Scanned::NoFrames
            }
        }
        fn finish(
            &mut self,
            _: &mut dyn CloseFs,
            parts: &[PathBuf],
            _: &Path,
            out: &Path,
            _: FinishFormat,
        ) -> Finished {
            let bytes: Vec<u8> = parts
                .iter()
                .flat_map(|p| std::fs::read(p).unwrap())
                .collect();
            std::fs::write(out, bytes).unwrap();
            Finished::Done
        }
        fn gif(
            &mut self,
            fs: &mut dyn CloseFs,
            parts: &[PathBuf],
            role: &Path,
            out: &Path,
            _: GifHand,
        ) -> Finished {
            self.finish(fs, parts, role, out, FinishFormat::Mp4)
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fr-queue-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn handed_on(dir: &Path, state: &StateDir, run: RunToken, gif: bool) -> String {
        let id = format!("{:032x}", 0x5eed_u128);
        let base = dir.join("clip");
        let ext = if gif { "gif" } else { "mp4" };
        let work = dir.join(format!("clip.{ext}.{run}.snapflare-rec1-part.mkv"));
        std::fs::write(&work, b"moov").unwrap();
        let exit = ExitFlag::default();
        let mut fs = RealFs::new(&exit);
        let mut part = FileRef::tokened(work.clone());
        part.id = Some(fs.identity(&work).unwrap());
        part.len = 4;
        let entry = Entry {
            id: id.clone(),
            run,
            format: FinishFormat::Mp4,
            fps: 30,
            go_us: None,
            kbps: 160,
            base,
            place: EntryPlace::InPlace,
            phase: JournalPhase::Remuxing,
            cur: 0,
            pieces: vec![vec![part]],
            placeholder: None,
            part: None,
            roles: Vec::new(),
            final_path: None,
            final_id: None,
            piece_stem: None,
            attempts: 0,
            scan: false,
            interrupted: false,
            redo: 0,
            gone: 0,
            placed: Vec::new(),
            work_deleted: Vec::new(),
            undeleted: Vec::new(),
            parked: None,
            keeping: None,
            staged: None,
            any_video: false,
            left: Vec::new(),
            answer: None,
            delivered: false,
            rev: 0,
            starts: 0,
            gif: gif.then(GifHand::default),
        };
        let mut journal = RealJournal::at(
            state
                .path()
                .join(StateSub::Journal.folder())
                .join(format!("{run}.json")),
        )
        .unwrap();
        journal.put(&id, Some(&entry)).unwrap();
        id
    }

    #[test]
    fn a_queued_recording_is_finished_and_placed_and_its_entry_cleared() {
        for gif in [false, true] {
            let dir = scratch(if gif { "gif" } else { "mp4" });
            let state = state_at(&dir.join("state")).unwrap();
            let run = RunToken::from_raw(0xf1 + u64::from(gif));
            let id = handed_on(&dir, &state, run, gif);
            let got = finish(&state, run, &id, &mut CopyFinish, &ExitFlag::default());
            let (want, kind) = if gif {
                ("clip.gif", EndKind::Gif)
            } else {
                ("clip.mp4", EndKind::Finished)
            };
            assert_eq!(
                got,
                FinishAnswer::Saved {
                    path: dir.join(want),
                    kind,
                    more: None
                }
            );
            assert_eq!(std::fs::read(dir.join(want)).unwrap(), b"moov");
            let left: Vec<String> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n != "state")
                .collect();
            assert_eq!(left, [want]);
            let journal = RealJournal::at(
                state
                    .path()
                    .join(StateSub::Journal.folder())
                    .join(format!("{run}.json")),
            )
            .unwrap();
            assert!(journal.ids().is_empty());
            drop((journal, state));
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[test]
    fn quit_now_before_the_finish_keeps_the_recording_for_the_next_start() {
        let dir = scratch("stopped");
        let state = state_at(&dir.join("state")).unwrap();
        let run = RunToken::from_raw(0xf3);
        let id = handed_on(&dir, &state, run, false);
        let exit = ExitFlag::default();
        exit.set();
        let got = finish(&state, run, &id, &mut CopyFinish, &exit);
        assert!(
            matches!(&got, FinishAnswer::Kept { words } if words.contains("next start")),
            "{got:?}"
        );
        assert!(dir
            .join(format!("clip.mp4.{run}.snapflare-rec1-part.mkv"))
            .exists());
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_piece_kept_as_mkv_carries_its_notice() {
        let answer = Answer::Saved {
            pieces: vec![
                SavedPiece {
                    path: Some(PathBuf::from(r"D:\a.mp4")),
                    kind: EndKind::Finished,
                },
                SavedPiece {
                    path: Some(PathBuf::from(r"D:\a (2).mkv")),
                    kind: EndKind::RawMkv,
                },
            ],
            left: Vec::new(),
        };
        let FinishAnswer::Saved { path, kind, more } =
            answer_of(Outcome::Answered(answer), None)
        else {
            panic!()
        };
        assert_eq!((path, kind), (PathBuf::from(r"D:\a.mp4"), EndKind::Finished));
        assert_eq!(
            more.as_deref(),
            Some("Saved in two pieces; the second was kept as MKV: a (2).mkv")
        );
        let lossless = Answer::Saved {
            pieces: vec![SavedPiece {
                path: Some(PathBuf::from(r"D:\b.mkv")),
                kind: EndKind::FreeSpace,
            }],
            left: Vec::new(),
        };
        let FinishAnswer::Saved { more, .. } = answer_of(Outcome::Answered(lossless), None) else {
            panic!()
        };
        assert_eq!(
            more.as_deref(),
            Some("Kept as MKV, uncut, with lossless sound: b.mkv")
        );
        assert_eq!(
            answer_of(Outcome::Answered(Answer::TooShort), None),
            FinishAnswer::TooShort
        );
    }
}
