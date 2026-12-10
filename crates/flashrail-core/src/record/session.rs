//! Pure recording session state machine governing segments (Pause/Resume), capture fallbacks
//! (`ddagrab` -> `gdigrab`), encoder selection, and piece rollovers.

use std::path::PathBuf;

use crate::record::capture::{Capture, CapturePlan};
use crate::record::contract::{CaptureKind, EncoderKind, EndWhy, PauseReason, RecId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionState {
    Idle,
    Recording { part: u32 },
    Paused { part: u32, reason: PauseReason },
    Closing,
    Done,
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartSpec {
    pub part: u32,
    pub work: PathBuf,
    pub graph: PathBuf,
    pub capture: Capture,
    pub encoder: EncoderKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    StartPart(PartSpec),
    StopCurrentPart { for_pause: bool },
    FinishSession(EndWhy),
    Fail(String),
}

/// Coordinates pause/resume segment numbers and automatic `ddagrab` -> `gdigrab` fallback.
#[derive(Debug)]
pub struct Session {
    pub id: RecId,
    pub state: SessionState,
    pub plan: CapturePlan,
    pub active_capture: Capture,
    pub encoder: EncoderKind,
    pub work_dir: PathBuf,
    pub base_stem: String,
    pub current_part: u32,
    pub parts: Vec<PathBuf>,
    pub tried_gdi_fallback: bool,
}

impl Session {
    pub fn new(
        id: RecId,
        plan: CapturePlan,
        encoder: EncoderKind,
        work_dir: PathBuf,
        base_stem: String,
    ) -> Self {
        let active_capture = plan.first.clone();
        Self {
            id,
            state: SessionState::Idle,
            plan,
            active_capture,
            encoder,
            work_dir,
            base_stem,
            current_part: 0,
            parts: Vec::new(),
            tried_gdi_fallback: false,
        }
    }

    pub fn begin(&mut self) -> Action {
        self.start_next_part()
    }

    pub fn pause_reason(&self) -> Option<PauseReason> {
        match self.state {
            SessionState::Paused { reason, .. } => Some(reason),
            SessionState::Idle
            | SessionState::Recording { .. }
            | SessionState::Closing
            | SessionState::Done
            | SessionState::Failed(_) => None,
        }
    }

    pub fn pause(&mut self, reason: PauseReason) -> Option<Action> {
        match self.state {
            SessionState::Recording { part } => {
                self.state = SessionState::Paused { part, reason };
                Some(Action::StopCurrentPart { for_pause: true })
            }
            _ => None,
        }
    }

    pub fn resume(&mut self) -> Option<Action> {
        match self.state {
            SessionState::Paused { .. } => Some(self.start_next_part()),
            _ => None,
        }
    }

    pub fn stop(&mut self, why: EndWhy) -> Action {
        match self.state {
            SessionState::Recording { .. } => {
                self.state = SessionState::Closing;
                Action::FinishSession(why)
            }
            SessionState::Paused { .. } | SessionState::Idle => {
                self.state = SessionState::Closing;
                Action::FinishSession(why)
            }
            SessionState::Closing | SessionState::Done | SessionState::Failed(_) => {
                Action::FinishSession(why)
            }
        }
    }

    pub fn on_part_failed(&mut self, why: &str) -> Action {
        if !self.tried_gdi_fallback && self.active_capture.kind() == CaptureKind::Ddagrab {
            self.tried_gdi_fallback = true;
            self.active_capture = self.plan.fallback.clone();
            return self.start_next_part();
        }
        if self.encoder != EncoderKind::Libx264 {
            self.encoder = EncoderKind::Libx264;
            return self.start_next_part();
        }
        self.state = SessionState::Failed(why.to_owned());
        Action::Fail(why.to_owned())
    }

    fn start_next_part(&mut self) -> Action {
        self.current_part += 1;
        let part = self.current_part;
        let work = self.work_dir.join(format!(
            "{}.{}.snapflare-rec{part}-part.mkv",
            self.base_stem, self.id
        ));
        let graph = self
            .work_dir
            .join(format!("{}.{}.graph-{part}.txt", self.base_stem, self.id));
        self.parts.push(work.clone());
        self.state = SessionState::Recording { part };
        Action::StartPart(PartSpec {
            part,
            work,
            graph,
            capture: self.active_capture.clone(),
            encoder: self.encoder,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::capture::{DdaInput, Rotation};

    fn test_plan() -> CapturePlan {
        CapturePlan {
            first: Capture::Ddagrab {
                adapter: 0,
                ids: (0, 0),
                crop: None,
                inputs: vec![DdaInput {
                    output: 0,
                    rotation: Rotation::Rotate0,
                    grab: None,
                    texture: (1920, 1080),
                    opened: (0, 0),
                    at: (0, 0),
                }],
            },
            fallback: Capture::Gdigrab {
                region: None,
                desktop: (1920, 1080),
            },
            gdi_why: None,
        }
    }

    #[test]
    fn pause_resume_increments_part_and_dda_fallback_retries_gdigrab() {
        let mut s = Session::new(
            RecId(1),
            test_plan(),
            EncoderKind::H264Nvenc,
            PathBuf::from("work"),
            "clip".into(),
        );
        let Action::StartPart(p1) = s.begin() else {
            panic!()
        };
        assert_eq!(p1.part, 1);
        assert_eq!(p1.capture.kind(), CaptureKind::Ddagrab);

        assert!(matches!(
            s.pause(PauseReason::User),
            Some(Action::StopCurrentPart { for_pause: true })
        ));
        let Some(Action::StartPart(p2)) = s.resume() else {
            panic!()
        };
        assert_eq!(p2.part, 2);

        let Action::StartPart(p3) = s.on_part_failed("ddagrab busy") else {
            panic!()
        };
        assert_eq!(p3.part, 3);
        assert_eq!(p3.capture.kind(), CaptureKind::Gdigrab);
    }
}
