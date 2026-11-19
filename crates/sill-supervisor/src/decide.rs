//! What the supervisor does after an app exits: quit, respawn, relaunch, end or stop.
//! Pure: the caller passes the clock.

use std::time::{Duration, Instant};

/// The app's `Quitting` frame, as the generation that sent it recorded it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub restart: bool,
    pub session_ending: bool,
}

/// Everything the supervisor knows about one app process. Replaced whole at every spawn, so no
/// mark, `closed` or "pipe ended" can outlive the app it belongs to. The unacknowledged
/// forwards are the queue's, carried over explicitly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Generation {
    /// 1 for the first app, counting every spawn after it. 0 before any spawn.
    pub number: u32,
    pub pid: u32,
    pub job_name: String,
    /// The window answers 2 and queues nothing.
    pub closed: bool,
    /// `acks` read the acknowledgement pipe to its end.
    pub pipe_ended: bool,
    pub mark: Option<Mark>,
}

impl Generation {
    pub fn new(number: u32, pid: u32, job_name: String) -> Generation {
        Generation {
            number,
            pid,
            job_name,
            closed: false,
            pipe_ended: false,
            mark: None,
        }
    }
    /// Before the first spawn: open to forwards, no app.
    pub fn none() -> Generation {
        Generation::new(0, 0, String::new())
    }
}

/// The process a forward's right to take the foreground goes to: the running app of `gen`, never
/// anybody else, and nobody while no app runs.
pub fn foreground_for(gen: &Generation) -> Option<u32> {
    (gen.number > 0 && gen.pid != 0 && !gen.pipe_ended).then_some(gen.pid)
}

/// How the app ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppExit {
    pub code: u32,
    pub uptime: Duration,
    /// `CreateProcessW` failed: an abnormal exit with uptime 0.
    pub spawn_error: Option<String>,
}

/// The loop guard: relaunch at all (the gate), the 60 s floor and two counted relaunches in 10
/// minutes. Abnormal relaunches are counted. A respawn the app asked for is not, unless the app
/// lived under the floor: two such quick respawns in a row inside the window refuse a third.
#[derive(Clone, Debug)]
pub struct Guard {
    pub gate: bool,
    pub min_uptime: Duration,
    pub window: Duration,
    relaunches: Vec<Instant>,
    quick_respawns: Vec<Instant>,
}

impl Guard {
    pub fn new(gate: bool, min_uptime: Duration, window: Duration) -> Guard {
        Guard {
            gate,
            min_uptime,
            window,
            relaunches: Vec::new(),
            quick_respawns: Vec::new(),
        }
    }
    pub fn record_relaunch(&mut self, at: Instant) {
        self.relaunches.push(at);
    }
    pub fn counted_in_window(&self, now: Instant) -> usize {
        self.relaunches
            .iter()
            .filter(|t| now.saturating_duration_since(**t) < self.window)
            .count()
    }
    /// A respawn after an app that lived `uptime`. One that lived past the floor ends the row.
    pub fn record_respawn(&mut self, at: Instant, uptime: Duration) {
        if uptime >= self.min_uptime {
            self.quick_respawns.clear();
        } else {
            self.quick_respawns.push(at);
        }
    }
    pub fn quick_respawns_in_window(&self, now: Instant) -> usize {
        self.quick_respawns
            .iter()
            .filter(|t| now.saturating_duration_since(**t) < self.window)
            .count()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The person quit: exit, or start a fresh app for whatever is unacknowledged at the second
    /// read under the queue lock.
    Quit(String),
    /// `--restarted`, uncounted unless the app lived under the floor.
    Respawn(String),
    /// `--restarted-after-crash`, counted.
    Relaunch(String),
    /// Spawn nothing on any path, drop the unacknowledged forwards with a log line, exit 0: the
    /// session is ending or the exit was an external kill.
    End(String),
    /// The stop path with its notice.
    Stop(String),
}

/// The decision: `ending` first, so the veto is one rule.
pub fn decide(
    exit: &AppExit,
    mark: Option<Mark>,
    ending: bool,
    guard: &Guard,
    now: Instant,
) -> Outcome {
    let code = exit.code;
    if ending || mark.is_some_and(|m| m.session_ending) {
        return Outcome::End("the session is ending: nothing is started".into());
    }
    if let Some(e) = &exit.spawn_error {
        return Outcome::Stop(format!("the app could not be started: {e}"));
    }
    match code {
        crate::code::QUIT => {
            return match mark {
                Some(_) => Outcome::Quit("the app quit".into()),
                None => Outcome::End(
                    "exit 0 with no Quitting frame before it: an external kill, nothing is started"
                        .into(),
                ),
            };
        }
        crate::code::RESTART => return respawn("restart code 75".into(), exit, guard, now),
        _ => {}
    }
    if let Some(m) = mark {
        if m.restart {
            return respawn(
                format!("a restart was asked for, then exit {code:#x}"),
                exit,
                guard,
                now,
            );
        }
        return Outcome::Quit(format!("the app quit, then exit {code:#x}"));
    }
    if !guard.gate {
        return Outcome::Stop(format!("exit {code:#x} outside the gate: no relaunch"));
    }
    if exit.uptime < guard.min_uptime {
        return Outcome::Stop(format!(
            "exit {code:#x} after {} ms, under {} ms: no relaunch",
            exit.uptime.as_millis(),
            guard.min_uptime.as_millis()
        ));
    }
    if guard.counted_in_window(now) >= 2 {
        return Outcome::Stop(format!(
            "exit {code:#x}: two relaunches inside the window already: no third"
        ));
    }
    Outcome::Relaunch(format!(
        "exit {code:#x} after {} ms: relaunch",
        exit.uptime.as_millis()
    ))
}

/// A restart the app asked for. A third in a row from an app that lived under the floor each time
/// stops, as an app that asks at every start would otherwise restart forever.
fn respawn(reason: String, exit: &AppExit, guard: &Guard, now: Instant) -> Outcome {
    if exit.uptime < guard.min_uptime && guard.quick_respawns_in_window(now) >= 2 {
        return Outcome::Stop(format!(
            "{reason} after {} ms: the third restart in a row under {} ms, no respawn",
            exit.uptime.as_millis(),
            guard.min_uptime.as_millis()
        ));
    }
    Outcome::Respawn(format!("{reason}, uncounted"))
}

/// After a `Quit`, under the queue lock, with the job empty: anything
/// unacknowledged starts a fresh app and the window stays open; an empty queue closes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterQuit {
    FreshApp,
    Exit,
}

pub fn after_quit(unacknowledged: usize) -> AfterQuit {
    if unacknowledged > 0 {
        AfterQuit::FreshApp
    } else {
        AfterQuit::Exit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: Duration = Duration::from_secs(60);
    const WIN: Duration = Duration::from_secs(600);

    fn exit(code: u32, uptime_ms: u64) -> AppExit {
        AppExit {
            code,
            uptime: Duration::from_millis(uptime_ms),
            spawn_error: None,
        }
    }
    fn guard() -> Guard {
        Guard::new(true, MIN, WIN)
    }
    fn quit() -> Option<Mark> {
        Some(Mark {
            restart: false,
            session_ending: false,
        })
    }
    fn wish() -> Option<Mark> {
        Some(Mark {
            restart: true,
            session_ending: false,
        })
    }
    fn is_end(o: &Outcome) -> bool {
        matches!(o, Outcome::End(_))
    }

    #[test]
    fn the_foreground_goes_to_the_running_app_alone() {
        let running = Generation::new(3, 4242, "job".into());
        assert_eq!(foreground_for(&running), Some(4242));
        assert_eq!(foreground_for(&Generation::none()), None);
        let ended = Generation {
            pipe_ended: true,
            ..running
        };
        assert_eq!(foreground_for(&ended), None);
    }

    #[test]
    fn ending_vetoes_every_spawn() {
        let now = Instant::now();
        let g = guard();
        for (e, m) in [
            (exit(0, 90_000), quit()),
            (exit(75, 90_000), None),
            (exit(0xC000_0005, 90_000), wish()),
            (exit(76, 90_000), None),
            (exit(0xC000_0409, 90_000), None),
        ] {
            assert!(is_end(&decide(&e, m, true, &g, now)), "{e:?} {m:?}");
        }
        let frame = Some(Mark {
            restart: true,
            session_ending: true,
        });
        assert!(is_end(&decide(&exit(0, 90_000), frame, false, &g, now)));
        assert!(is_end(&decide(&exit(75, 90_000), frame, false, &g, now)));
        let failed = AppExit {
            code: 0,
            uptime: Duration::ZERO,
            spawn_error: Some("error 2".into()),
        };
        assert!(is_end(&decide(&failed, None, true, &g, now)));
    }

    #[test]
    fn exit_zero_after_a_quitting_frame_is_a_quit() {
        let o = decide(&exit(0, 5), quit(), false, &guard(), Instant::now());
        assert!(matches!(o, Outcome::Quit(_)));
        assert_eq!(after_quit(0), AfterQuit::Exit);
        assert_eq!(after_quit(1), AfterQuit::FreshApp);
    }

    #[test]
    fn exit_zero_with_no_quitting_frame_is_an_external_kill() {
        let o = decide(&exit(0, 90_000), None, false, &guard(), Instant::now());
        assert!(is_end(&o), "{o:?}");
    }

    #[test]
    fn restart_code_wins_over_a_quitting_mark() {
        let o = decide(&exit(75, 5), quit(), false, &guard(), Instant::now());
        assert!(matches!(o, Outcome::Respawn(_)), "{o:?}");
    }

    #[test]
    fn a_restart_wish_then_a_crash_respawns_and_a_plain_mark_then_a_crash_quits() {
        let now = Instant::now();
        assert!(matches!(
            decide(&exit(0xC000_0005, 5), wish(), false, &guard(), now),
            Outcome::Respawn(_)
        ));
        assert!(matches!(
            decide(&exit(0xC000_0005, 5), quit(), false, &guard(), now),
            Outcome::Quit(_)
        ));
        assert!(matches!(
            decide(&exit(76, 5), quit(), false, &guard(), now),
            Outcome::Quit(_)
        ));
    }

    #[test]
    fn outside_the_gate_an_abnormal_exit_stops() {
        let g = Guard::new(false, MIN, WIN);
        assert!(matches!(
            decide(&exit(101, 90_000), None, false, &g, Instant::now()),
            Outcome::Stop(_)
        ));
    }

    #[test]
    fn the_sixty_second_floor_is_exact() {
        let now = Instant::now();
        assert!(matches!(
            decide(&exit(101, 59_999), None, false, &guard(), now),
            Outcome::Stop(_)
        ));
        assert!(matches!(
            decide(&exit(101, 60_000), None, false, &guard(), now),
            Outcome::Relaunch(_)
        ));
    }

    #[test]
    fn code_76_is_counted_and_guarded() {
        let now = Instant::now();
        let mut g = guard();
        assert!(matches!(
            decide(&exit(76, 59_000), None, false, &g, now),
            Outcome::Stop(_)
        ));
        assert!(matches!(
            decide(&exit(76, 61_000), None, false, &g, now),
            Outcome::Relaunch(_)
        ));
        g.record_relaunch(now);
        g.record_relaunch(now);
        assert!(matches!(
            decide(&exit(76, 61_000), None, false, &g, now),
            Outcome::Stop(_)
        ));
    }

    #[test]
    fn two_counted_relaunches_refuse_the_third_until_one_ages_out() {
        let t0 = Instant::now();
        let mut g = guard();
        g.record_relaunch(t0);
        assert!(matches!(
            decide(&exit(101, 61_000), None, false, &g, t0),
            Outcome::Relaunch(_)
        ));
        g.record_relaunch(t0 + Duration::from_secs(1));
        assert!(matches!(
            decide(
                &exit(101, 61_000),
                None,
                false,
                &g,
                t0 + Duration::from_secs(2)
            ),
            Outcome::Stop(_)
        ));
        let later = t0 + WIN + Duration::from_millis(1);
        assert!(matches!(
            decide(&exit(101, 61_000), None, false, &g, later),
            Outcome::Relaunch(_)
        ));
    }

    #[test]
    fn restart_respawns_are_never_counted() {
        let now = Instant::now();
        let g = guard();
        for _ in 0..5 {
            assert!(matches!(
                decide(&exit(75, 1), None, false, &g, now),
                Outcome::Respawn(_)
            ));
        }
        assert_eq!(g.counted_in_window(now), 0);
    }

    #[test]
    fn a_third_quick_restart_in_a_row_stops_and_a_slow_one_ends_the_row() {
        let t0 = Instant::now();
        let quick = Duration::from_millis(1_000);
        let mut g = guard();
        for i in 0..2 {
            let o = decide(&exit(75, 1_000), None, false, &g, t0);
            assert!(matches!(o, Outcome::Respawn(_)), "restart {i}: {o:?}");
            g.record_respawn(t0, quick);
        }
        let o = decide(&exit(75, 1_000), None, false, &g, t0);
        assert!(
            matches!(&o, Outcome::Stop(r) if r.contains("third restart")),
            "{o:?}"
        );
        assert!(matches!(
            decide(&exit(0xC000_0005, 1_000), wish(), false, &g, t0),
            Outcome::Stop(_)
        ));
        // An app that lived past the floor still restarts, and its respawn ends the row.
        assert!(matches!(
            decide(&exit(75, 60_000), None, false, &g, t0),
            Outcome::Respawn(_)
        ));
        g.record_respawn(t0, MIN);
        assert!(matches!(
            decide(&exit(75, 1_000), None, false, &g, t0),
            Outcome::Respawn(_)
        ));
        assert_eq!(g.counted_in_window(t0), 0, "respawns are not relaunches");
    }

    #[test]
    fn quick_restarts_age_out_of_the_window() {
        let t0 = Instant::now();
        let mut g = guard();
        g.record_respawn(t0, Duration::from_millis(1));
        g.record_respawn(t0, Duration::from_millis(1));
        assert!(matches!(
            decide(&exit(75, 1), None, false, &g, t0),
            Outcome::Stop(_)
        ));
        assert!(matches!(
            decide(&exit(75, 1), None, false, &g, t0 + WIN),
            Outcome::Respawn(_)
        ));
    }

    #[test]
    fn a_spawn_failure_stops_at_once() {
        let failed = AppExit {
            code: u32::MAX,
            uptime: Duration::ZERO,
            spawn_error: Some("error 2".into()),
        };
        let o = decide(&failed, None, false, &guard(), Instant::now());
        assert!(
            matches!(&o, Outcome::Stop(r) if r.contains("error 2")),
            "{o:?}"
        );
    }

    #[test]
    fn a_new_generation_carries_no_mark_closed_or_pipe_end() {
        let mut g = Generation::new(1, 10, "j1".into());
        g.closed = true;
        g.pipe_ended = true;
        g.mark = quit();
        let fresh = Generation::new(2, 11, "j2".into());
        assert!(!fresh.closed && !fresh.pipe_ended && fresh.mark.is_none());
        let o = decide(&exit(0, 5), fresh.mark, false, &guard(), Instant::now());
        assert!(
            is_end(&o),
            "a frameless exit 0 after a fresh app is an external kill"
        );
        let o = decide(&exit(0, 5), quit(), false, &guard(), Instant::now());
        assert!(
            matches!(o, Outcome::Quit(_)),
            "the fresh app's own frame makes it a quit"
        );
    }
}
