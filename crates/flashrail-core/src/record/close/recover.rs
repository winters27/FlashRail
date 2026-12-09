//! Startup recovery and held-copy verification (`Recovery::claims` + `HeldRelease`).
//!
//! Invoked directly from [`crate::core::Core::start`] immediately after `startup::run(self)`
//! (preserving `startup::DUTIES` at 14 items) and dispatches disk/FFmpeg work onto
//! `WorkerKind::Record` so the UI thread never blocks at launch.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::core::Core;
use crate::ffmpeg::{verify_in, FfmpegSeen};
use crate::record::close::drive::{Close, Outcome};
use crate::record::close::finish::FfmpegFinisher;
use crate::record::close::{read_back_verify, StagedPlacer};
use crate::record::contract::{
    ExitFlag, FileIdentityCheck, HeldNotice, HeldRecord, HeldState, RunToken, StateDir, StateSub,
    PART_SUFFIX, PLACE_SUFFIX,
};
use crate::record::journal::{
    identity_of_path, journal_files_in, CloseFs, Entry, EntryLog, JournalPhase, RealFs, RealJournal,
};
use crate::workers::WorkerKind;

/// Dispatches non-blocking startup recording recovery and held-copy checks onto `WorkerKind::Record`.
pub fn run(core: &'static Core) {
    let data_dir = core.paths.data_dir().to_path_buf();
    let _ = core
        .workers
        .dispatch(&core.threads, WorkerKind::Record, move || {
            let rec_dir = core.recording.resolve_recordings_dir(core);
            let Ok(state) = crate::record::probe_worker::resolve_state_dir(None) else {
                return;
            };
            let exit = core.recording.exit_flag();
            let current_run = core.recording.run_token();
            let mut search_dirs = vec![rec_dir, state.path().join(StateSub::RecWork.folder())];
            search_dirs.sort();
            search_dirs.dedup();
            recover_state_dir(
                &state,
                &data_dir,
                &search_dirs,
                current_run,
                core.recording.ffmpeg_seen(),
                core.recording.tickets().as_atomic(),
                &exit,
            );
        });
}

/// Collects every file path currently claimed by persisted journal entries so orphan sweeping
/// never deletes work files still owned by active, parked, or interrupted sessions.
pub fn claims(journal_dir: &Path) -> HashSet<PathBuf> {
    let mut kept = HashSet::new();
    for (_run, path) in journal_files_in(journal_dir) {
        let Ok(j) = RealJournal::at(path) else {
            continue;
        };
        for id in j.ids() {
            let Some(entry) = j.get(&id) else {
                continue;
            };
            collect_entry_claims(&entry, &mut kept);
        }
    }
    kept
}

fn collect_entry_claims(entry: &Entry, kept: &mut HashSet<PathBuf>) {
    for piece in &entry.pieces {
        for r in piece {
            kept.insert(normalize(&r.path));
        }
    }
    if let Some(p) = &entry.part {
        kept.insert(normalize(&p.path));
    }
    for r in &entry.roles {
        kept.insert(normalize(&r.path));
    }
    if let Some(staged) = &entry.staged {
        if let Some(n) = &staged.named {
            kept.insert(normalize(&n.target));
        }
        if let Some((aside, _)) = &staged.old_aside {
            kept.insert(normalize(aside));
        }
        if let Some(pl) = &staged.placed {
            kept.insert(normalize(&pl.path));
        }
    }
}

fn normalize(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_ascii_lowercase())
}

/// Recovers interrupted journals, releases verified held copies, and sweeps unclaimed leftovers.
pub fn recover_state_dir(
    state: &StateDir,
    data_dir: &Path,
    leftover_dirs: &[PathBuf],
    current_run: RunToken,
    seen: &FfmpegSeen,
    tickets: &std::sync::atomic::AtomicU64,
    exit: &ExitFlag,
) -> Vec<HeldNotice> {
    let journal_dir = state.path().join(StateSub::Journal.folder());
    let ffmpeg = verify_in(data_dir, seen, tickets).ok();

    for (run, jpath) in journal_files_in(&journal_dir) {
        if exit.is_set() {
            break;
        }
        if run == current_run {
            continue;
        }
        let Ok(mut journal) = RealJournal::at(jpath) else {
            continue;
        };
        for id in journal.ids() {
            if exit.is_set() {
                break;
            }
            let Some(entry) = journal.get(&id) else {
                continue;
            };
            if entry.phase == JournalPhase::Parked {
                continue;
            }
            let Some(ref ff) = ffmpeg else {
                continue;
            };
            let stop = || exit.is_set();
            let scratch = state
                .path()
                .join(StateSub::RecWork.folder())
                .join(format!("{run}.{id}"));
            let mut finisher = FfmpegFinisher::new(ff.clone(), entry.fps, entry.kbps, scratch, &stop);
            let mut fs = RealFs::new(exit);
            let mut placer = StagedPlacer::new(state, exit);
            let mut noop = |_: &mut dyn CloseFs| {};
            if let Ok(mut close) = Close::load(&mut fs, &mut journal, &mut finisher, &mut placer, &id)
            {
                let outcome = close.run(&mut noop);
                if matches!(outcome, Outcome::Stopped) {
                    break;
                }
            }
        }
    }

    let kept = claims(&journal_dir);
    for dir in leftover_dirs {
        if exit.is_set() {
            break;
        }
        sweep_unclaimed_parts(dir, &kept);
    }

    release_held_copies(state, exit)
}

/// Removes orphaned `.snapflare-part` / `.snapflare-place-part` files not claimed by any journal.
pub fn sweep_unclaimed_parts(dir: &Path, claimed: &HashSet<PathBuf>) -> usize {
    let Ok(read) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for item in read.flatten() {
        let p = item.path();
        if !p.is_file() {
            continue;
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if !name.contains(PART_SUFFIX) && !name.contains(PLACE_SUFFIX) {
            continue;
        }
        if claimed.contains(&normalize(&p)) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Verifies local held copies on cold boot; removes local holds when remote destination matches,
/// or surfaces a [`HeldNotice`] when a destination disappeared or changed unexpectedly.
pub fn release_held_copies(state: &StateDir, exit: &ExitFlag) -> Vec<HeldNotice> {
    let held_dir = state.path().join(StateSub::Held.folder());
    let Ok(read) = std::fs::read_dir(&held_dir) else {
        return Vec::new();
    };
    let mut notices = Vec::new();
    for item in read.flatten() {
        if exit.is_set() {
            break;
        }
        let p = item.path();
        if p.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(&p) else {
            continue;
        };
        let Ok(mut rec) = serde_json::from_str::<HeldRecord>(&raw) else {
            continue;
        };
        if rec.state != HeldState::Live {
            continue;
        }
        let (_proven, equal) = read_back_verify(&rec.placed_path, rec.len, &rec.sha256, exit);
        if exit.is_set() {
            break;
        }
        if equal {
            let ext = rec
                .placed_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("mp4");
            let local_copy = held_dir.join(format!("{}.{:016x}.{ext}", rec.run, rec.nonce));
            let _ = state.held_lock().hold(|()| {
                let _ = std::fs::remove_file(&local_copy);
                let _ = std::fs::remove_file(&p);
            });
        } else {
            let changed_id = rec
                .final_id
                .as_ref()
                .zip(identity_of_path(&rec.placed_path).ok())
                .is_some_and(|(a, b)| !a.same_file(&b));
            if changed_id {
                rec.state = HeldState::PutBack;
            }
            notices.push(HeldNotice {
                nonce: rec.nonce,
                title: String::from("Kept local recording backup"),
                body: format!(
                    "{} could not be confirmed on the destination drive yet.",
                    rec.placed_path.display()
                ),
                path: rec.placed_path.clone(),
            });
        }
    }
    notices
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::contract::StateDir;
    use crate::record::journal::{EntryPlace, FileRef, FinishFormat};
    use crate::record::probe_worker::state_at;

    #[test]
    fn claims_protects_journaled_parts_while_sweeping_orphans() {
        let dir = std::env::temp_dir().join(format!("fr-recover-claims-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state: StateDir = state_at(&dir.join("state")).unwrap();
        let rec_dir = dir.join("recordings");
        std::fs::create_dir_all(&rec_dir).unwrap();

        let claimed_part = rec_dir.join(format!("kept{PART_SUFFIX}.mkv"));
        let orphan_part = rec_dir.join(format!("orphan{PART_SUFFIX}.mkv"));
        std::fs::write(&claimed_part, b"keep").unwrap();
        std::fs::write(&orphan_part, b"junk").unwrap();

        let run = RunToken::from_raw(0xaa);
        let id = format!("{:032x}", 1u128);
        let entry = Entry {
            id: id.clone(),
            run,
            format: FinishFormat::Mp4,
            fps: 30,
            go_us: None,
            kbps: 160,
            base: rec_dir.join("clip"),
            place: EntryPlace::InPlace,
            phase: JournalPhase::Parked,
            cur: 0,
            pieces: vec![vec![FileRef::tokened(claimed_part.clone())]],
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
            parked: Some(crate::record::journal::Parked::NotConfirmed),
            keeping: None,
            staged: None,
            any_video: true,
            left: Vec::new(),
            answer: None,
            delivered: false,
            rev: 0,
            starts: 0,
            gif: None,
        };
        let mut j = RealJournal::at(
            state
                .path()
                .join(StateSub::Journal.folder())
                .join(format!("{run}.json")),
        )
        .unwrap();
        j.put(&id, Some(&entry)).unwrap();

        let kept = claims(&state.path().join(StateSub::Journal.folder()));
        let swept = sweep_unclaimed_parts(&rec_dir, &kept);
        assert_eq!(swept, 1);
        assert!(claimed_part.exists());
        assert!(!orphan_part.exists());

        drop((j, state));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
