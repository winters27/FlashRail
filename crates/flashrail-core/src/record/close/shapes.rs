//! Deterministic crash-model test shapes verifying multi-piece, staged, parked, and recovery paths.

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use crate::record::close::drive::{Acted, Close, Outcome, Pick};
    use crate::record::close::finish::{Finished, Finisher, Scanned};
    use crate::record::close::recover::recover_state_dir;
    use crate::record::close::{NoPlacer, PlaceAnswer, PlaceLog, Placer};
    use crate::record::contract::{
        DestKind, DestVolume, ExitFlag, PlaceCap, Placed, RunToken, StagedTarget, StagedWhy,
        StateSub, VolumeId,
    };
    use crate::record::journal::{
        Answer, CloseFs, EndKind, Entry, EntryLog, EntryPlace, FileRef, FinishFormat, GifHand,
        JournalPhase, Parked, RealFs, RealJournal, SavedPiece,
    };
    use crate::record::probe_worker::state_at;

    struct ModelFinisher {
        has_frames: bool,
        gif_fail: bool,
        no_room: bool,
    }

    impl Finisher for ModelFinisher {
        fn room(&mut self, _: &mut dyn CloseFs, _: &[PathBuf], _: &Path) -> bool {
            !self.no_room
        }

        fn scan(&mut self, _: &mut dyn CloseFs, _: &[PathBuf], _: Option<Duration>) -> Scanned {
            if self.has_frames {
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
                .flat_map(|p| std::fs::read(p).unwrap_or_default())
                .collect();
            let _ = std::fs::write(out, bytes);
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
            if self.gif_fail {
                return Finished::Failed;
            }
            self.finish(fs, parts, role, out, FinishFormat::Mp4)
        }
    }

    struct ParkOncePlacer {
        fail_first: bool,
    }

    impl Placer for ParkOncePlacer {
        fn place(
            &mut self,
            src: &Path,
            target: &StagedTarget,
            log: &mut dyn PlaceLog,
        ) -> PlaceAnswer {
            if self.fail_first {
                self.fail_first = false;
                let _ = log.read_back_failed(1);
                return PlaceAnswer::Parked {
                    why: Parked::NotConfirmed,
                };
            }
            if let Some(parent) = target.final_path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            std::fs::copy(src, &target.final_path).unwrap();
            let placed = Placed {
                path: target.final_path.clone(),
                id: None,
                verified: true,
            };
            let _ = log.placed(&placed);
            let _ = log.verified();
            PlaceAnswer::Placed { placed, held: None }
        }
    }

    #[test]
    fn multi_piece_and_gif_fallback_keep_playable_files() {
        let dir = std::env::temp_dir().join(format!("fr-shapes-gif-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = state_at(&dir.join("state")).unwrap();
        let run = RunToken::from_raw(0x101);
        let id = format!("{:032x}", 0x101u128);
        let p1 = dir.join("p1.snapflare-part.mkv");
        let p2 = dir.join("p2.snapflare-part.mkv");
        std::fs::write(&p1, b"part1").unwrap();
        std::fs::write(&p2, b"part2").unwrap();

        let entry = Entry {
            id: id.clone(),
            run,
            format: FinishFormat::Mp4,
            fps: 30,
            go_us: None,
            kbps: 160,
            base: dir.join("clip"),
            place: EntryPlace::InPlace,
            phase: JournalPhase::Remuxing,
            cur: 0,
            pieces: vec![vec![FileRef::tokened(p1.clone())], vec![FileRef::tokened(p2.clone())]],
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
            gif: Some(GifHand::default()),
        };

        let mut j = RealJournal::at(
            state
                .path()
                .join(StateSub::Journal.folder())
                .join(format!("{run}.json")),
        )
        .unwrap();
        j.put(&id, Some(&entry)).unwrap();

        let exit = ExitFlag::default();
        let mut fs = RealFs::new(&exit);
        let mut finisher = ModelFinisher {
            has_frames: true,
            gif_fail: true,
            no_room: false,
        };
        let mut placer = NoPlacer;
        let mut close = Close::load(&mut fs, &mut j, &mut finisher, &mut placer, &id).unwrap();
        let mut noop = |_: &mut dyn CloseFs| {};
        let out = close.run(&mut noop);
        assert_eq!(
            out,
            Outcome::Answered(Answer::Saved {
                pieces: vec![
                    SavedPiece {
                        path: Some(dir.join("clip.mp4")),
                        kind: EndKind::Finished
                    },
                    SavedPiece {
                        path: Some(dir.join("clip (2).mp4")),
                        kind: EndKind::Finished
                    },
                ],
                left: Vec::new(),
            })
        );
        assert!(!p1.exists() && !p2.exists());
        assert_eq!(std::fs::read(dir.join("clip.mp4")).unwrap(), b"part1");
        assert_eq!(std::fs::read(dir.join("clip (2).mp4")).unwrap(), b"part2");

        drop((j, state));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn parked_not_confirmed_supports_try_again_and_recovery_completion() {
        let dir = std::env::temp_dir().join(format!("fr-shapes-park-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = state_at(&dir.join("state")).unwrap();
        let work_dir = dir.join("work");
        let dest_dir = dir.join("share");
        std::fs::create_dir_all(&work_dir).unwrap();
        std::fs::create_dir_all(&dest_dir).unwrap();

        let run = RunToken::from_raw(0x202);
        let id = format!("{:032x}", 0x202u128);
        let p = work_dir.join("part.mkv");
        std::fs::write(&p, b"staged_video").unwrap();

        let target = StagedTarget {
            final_path: dest_dir.join("clip.mp4"),
            work_dir: work_dir.clone(),
            volume: DestVolume {
                kind: DestKind::Local,
                volume: VolumeId("share".into()),
                durable: true,
                cap: PlaceCap::Rename,
                max_file: None,
                synced: false,
                same_volume_as_work: false,
            },
            why: StagedWhy::Network,
            own: run,
            item: 1,
        };
        let entry = Entry {
            id: id.clone(),
            run,
            format: FinishFormat::Mp4,
            fps: 60,
            go_us: None,
            kbps: 160,
            base: dest_dir.join("clip"),
            place: EntryPlace::Staged {
                target: Box::new(target),
            },
            phase: JournalPhase::Remuxing,
            cur: 0,
            pieces: vec![vec![FileRef::tokened(p.clone())]],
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

        let exit = ExitFlag::default();
        let mut fs = RealFs::new(&exit);
        let mut finisher = ModelFinisher {
            has_frames: true,
            gif_fail: false,
            no_room: false,
        };
        let mut placer = ParkOncePlacer { fail_first: true };
        let mut close = Close::load(&mut fs, &mut j, &mut finisher, &mut placer, &id).unwrap();
        let mut noop = |_: &mut dyn CloseFs| {};
        assert_eq!(close.run(&mut noop), Outcome::Parked(Parked::NotConfirmed));

        let acted = close.act(Pick::TryAgain, &mut noop);
        assert!(matches!(acted, Acted::Ran(Outcome::Answered(Answer::Saved { .. }))));
        assert_eq!(
            std::fs::read(dest_dir.join("clip.mp4")).unwrap(),
            b"staged_video"
        );

        let seen = crate::ffmpeg::FfmpegSeen::new();
        let tickets = crate::ffmpeg::TicketCounter::new();
        let notices = recover_state_dir(
            &state,
            &dir,
            &[work_dir],
            RunToken::from_raw(0x999),
            &seen,
            tickets.as_atomic(),
            &exit,
        );
        assert!(notices.is_empty());

        drop(close);
        drop(j);
        drop(state);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
