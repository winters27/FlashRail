//! Single instance, the pure half:
//! every Win32 result mapped to what the process does next, and the forward payload's format.

/// `CreateMutexW(.., TRUE, "{id}-sim")`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Create {
    /// A handle, and the last error is not `ERROR_ALREADY_EXISTS`: a new mutex, owned.
    Created,
    /// A handle and `ERROR_ALREADY_EXISTS`: another supervisor holds it, or one is leaving.
    Exists,
    /// NULL and `ERROR_ACCESS_DENIED`: a supervisor at a higher integrity level.
    AccessDenied,
    /// NULL and any other error.
    Failed(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaimStep {
    Supervisor,
    PeerLoop,
    /// Look for the window once, send once: 1 is exit 0, anything else a record and exit 1.
    PeerOnce,
    Fail(u32),
}

pub fn on_create(c: Create) -> ClaimStep {
    match c {
        Create::Created => ClaimStep::Supervisor,
        Create::Exists => ClaimStep::PeerLoop,
        Create::AccessDenied => ClaimStep::PeerOnce,
        Create::Failed(e) => ClaimStep::Fail(e),
    }
}

/// What `SendMessageW(WM_COPYDATA)` gave, with the window's state and the last error set to 0
/// before the send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    Answer(isize),
    Zero { window_alive: bool, last_error: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerStep {
    /// Queued: exit 0.
    Done,
    /// The supervisor is closing, or the window died between the find and the send.
    NextTurn,
    /// Record the reason and exit 1.
    Fail(&'static str),
}

pub fn on_send(s: Sent) -> PeerStep {
    match s {
        Sent::Answer(1) => PeerStep::Done,
        Sent::Answer(2) => PeerStep::NextTurn,
        Sent::Answer(_) => PeerStep::Fail("the supervisor gave an answer this peer does not know"),
        Sent::Zero {
            window_alive: false,
            ..
        } => PeerStep::NextTurn,
        Sent::Zero {
            last_error: 1400, ..
        } => PeerStep::NextTurn,
        Sent::Zero { last_error: 5, .. } => PeerStep::Fail("refused by integrity"),
        Sent::Zero { last_error: 0, .. } => PeerStep::Fail("the supervisor refused the payload"),
        Sent::Zero { .. } => PeerStep::Fail("the send failed"),
    }
}

/// `WaitForSingleObject(mutex, 20 ms)` on a peer's next turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waited {
    Object0,
    Abandoned,
    Timeout,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterWait {
    /// The supervisor left; this peer owns the mutex and becomes the supervisor with its own
    /// arguments.
    Supervisor,
    /// Still held: look again, until the budget is spent.
    LookAgain,
    Fail,
}

pub fn on_wait(w: Waited) -> AfterWait {
    match w {
        Waited::Object0 | Waited::Abandoned => AfterWait::Supervisor,
        Waited::Timeout => AfterWait::LookAgain,
        Waited::Failed => AfterWait::Fail,
    }
}

/// A forward as v0.4.8's single-instance plugin sends it: `"{cwd}|{argv0}|{arg1}|...\0"`.
pub fn payload(cwd: &str, args: &[String]) -> Vec<u8> {
    let mut s = String::from(cwd);
    for a in args {
        s.push('|');
        s.push_str(a);
    }
    let mut b = s.into_bytes();
    b.push(0);
    b
}

/// Why the window refused a payload: it answers 0, and the peer records and exits 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Empty,
    TooLong,
    NoTerminator,
    NotUtf8,
    NoSeparator,
}

/// The window's parse, bounded by `cbData`, never by a NUL the sender chose.
pub fn parse_copydata(bytes: &[u8]) -> Result<String, Refused> {
    if bytes.is_empty() {
        return Err(Refused::Empty);
    }
    if bytes.len() > crate::MAX_PAYLOAD {
        return Err(Refused::TooLong);
    }
    let Some((&0, body)) = bytes.split_last() else {
        return Err(Refused::NoTerminator);
    };
    let text = std::str::from_utf8(body).map_err(|_| Refused::NotUtf8)?;
    if !text.contains('|') {
        return Err(Refused::NoSeparator);
    }
    Ok(text.to_string())
}

/// True when a payload's arguments after `argv0` are all lifecycle flags: dropped and logged,
/// never a toggle. A plain launch (no arguments) is a toggle and is kept.
pub fn only_lifecycle(payload: &str) -> bool {
    let rest: Vec<&str> = payload.split('|').skip(2).collect();
    !rest.is_empty() && rest.iter().all(|a| crate::flags::LIFECYCLE.contains(a))
}

/// Whether a forward hands the right to take the foreground on to the app: a launch the person
/// started does; one that carries only lifecycle flags (dropped) or asks Flashrail to quit shows nothing.
pub fn hands_the_foreground(payload: &str) -> bool {
    !only_lifecycle(payload)
        && !payload
            .split('|')
            .skip(2)
            .any(|a| a == crate::flags::QUIT || a == crate::flags::MEMORY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_launch_that_shows_something_hands_the_foreground_on() {
        assert!(hands_the_foreground("C:\\|flashrail.exe"));
        assert!(hands_the_foreground("C:\\|flashrail.exe|flashrail://open"));
        assert!(!hands_the_foreground("C:\\|flashrail.exe|--quit"));
        assert!(!hands_the_foreground("C:\\|flashrail.exe|--restarted"));
        assert!(!hands_the_foreground("C:\\|flashrail.exe|--memory"));
    }

    /// `--quit` and `--memory` are answered before the claim, so neither starts a Flashrail;
    /// anything else goes to the claim.
    #[test]
    fn quit_and_memory_never_claim() {
        let args = |rest: &[&str]| -> Vec<String> {
            std::iter::once("flashrail.exe")
                .chain(rest.iter().copied())
                .map(str::to_string)
                .collect()
        };
        use crate::flags::{before_the_claim, MEMORY, QUIT};
        assert_eq!(before_the_claim(&args(&["--memory"])), Some(MEMORY));
        assert_eq!(before_the_claim(&args(&["--quit"])), Some(QUIT));
        assert_eq!(before_the_claim(&args(&["--memory", "--quit"])), Some(QUIT));
        assert_eq!(before_the_claim(&args(&[])), None);
        assert_eq!(before_the_claim(&args(&["flashrail://open"])), None);
        assert_eq!(before_the_claim(&["--memory".to_string()]), None, "argv0 is not a flag");
    }

    #[test]
    fn every_create_result_has_its_step() {
        assert_eq!(on_create(Create::Created), ClaimStep::Supervisor);
        assert_eq!(on_create(Create::Exists), ClaimStep::PeerLoop);
        assert_eq!(on_create(Create::AccessDenied), ClaimStep::PeerOnce);
        assert_eq!(on_create(Create::Failed(87)), ClaimStep::Fail(87));
    }

    #[test]
    fn every_send_result_has_its_step() {
        assert_eq!(on_send(Sent::Answer(1)), PeerStep::Done);
        assert_eq!(on_send(Sent::Answer(2)), PeerStep::NextTurn);
        assert!(matches!(on_send(Sent::Answer(3)), PeerStep::Fail(_)));
        assert_eq!(
            on_send(Sent::Zero {
                window_alive: false,
                last_error: 0
            }),
            PeerStep::NextTurn
        );
        assert_eq!(
            on_send(Sent::Zero {
                window_alive: true,
                last_error: 1400
            }),
            PeerStep::NextTurn
        );
        assert_eq!(
            on_send(Sent::Zero {
                window_alive: true,
                last_error: 5
            }),
            PeerStep::Fail("refused by integrity")
        );
        assert_eq!(
            on_send(Sent::Zero {
                window_alive: true,
                last_error: 0
            }),
            PeerStep::Fail("the supervisor refused the payload")
        );
        assert!(matches!(
            on_send(Sent::Zero {
                window_alive: true,
                last_error: 87
            }),
            PeerStep::Fail(_)
        ));
    }

    #[test]
    fn every_wait_result_has_its_step() {
        assert_eq!(on_wait(Waited::Object0), AfterWait::Supervisor);
        assert_eq!(on_wait(Waited::Abandoned), AfterWait::Supervisor);
        assert_eq!(on_wait(Waited::Timeout), AfterWait::LookAgain);
        assert_eq!(on_wait(Waited::Failed), AfterWait::Fail);
    }

    #[test]
    fn a_payload_is_v048s_format_and_parses_back() {
        let p = payload(
            r"C:\work",
            &[r"C:\x\flashrail.exe".into(), "--x".into(), "a b".into()],
        );
        assert_eq!(p, b"C:\\work|C:\\x\\flashrail.exe|--x|a b\0");
        assert_eq!(
            parse_copydata(&p).unwrap(),
            r"C:\work|C:\x\flashrail.exe|--x|a b"
        );
    }

    #[test]
    fn bad_payloads_are_refused() {
        assert_eq!(parse_copydata(b""), Err(Refused::Empty));
        assert_eq!(parse_copydata(b"a|b"), Err(Refused::NoTerminator));
        assert_eq!(parse_copydata(b"a|\xff\0"), Err(Refused::NotUtf8));
        assert_eq!(parse_copydata(b"nobar\0"), Err(Refused::NoSeparator));
        let mut big = vec![b'a'; crate::MAX_PAYLOAD];
        big[1] = b'|';
        big.push(0);
        assert_eq!(parse_copydata(&big), Err(Refused::TooLong));
        let mut fits = vec![b'a'; crate::MAX_PAYLOAD - 1];
        fits[1] = b'|';
        fits.push(0);
        assert!(parse_copydata(&fits).is_ok());
    }

    #[test]
    fn only_lifecycle_flags_are_dropped() {
        assert!(only_lifecycle("C:\\|x.exe|--restarted"));
        assert!(only_lifecycle("C:\\|x.exe|--app|--restarted-after-crash"));
        assert!(!only_lifecycle("C:\\|x.exe"));
        assert!(!only_lifecycle("C:\\|x.exe|--restarted|file.txt"));
        assert!(!only_lifecycle("C:\\|x.exe|--quit"));
    }
}
