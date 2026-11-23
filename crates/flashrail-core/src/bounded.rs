//! Running a subprocess with a deadline, and reading what it says while it runs.
//!
//! Installing an extension spawns two programs Flashrail did not write. npm talks
//! to a registry over the network and esbuild reads whatever source arrived,
//! and both were run with [`std::process::Command::output`], which waits for
//! the child to close its pipes and has no way to stop waiting. A registry
//! that accepts the connection and then says nothing leaves an install with no
//! end: the window says "Installing" until somebody quits Flashrail.
//!
//! ## Why the output is streamed rather than collected
//!
//! `output()` reads both pipes to EOF and hands back the whole thing at once,
//! which is two problems in one call. Nothing can be shown while it runs, so a
//! ninety-second npm install is a spinner with no content; and the buffer is
//! unbounded, so a program that decides to print a megabyte of warnings is a
//! megabyte held for the length of the install. This empties both pipes as
//! the program writes, hands each line to the caller as it arrives, and keeps
//! only the last [`KEPT`] bytes for the error message.
//!
//! That is the same bargain the extension host already makes with a worker's
//! stdout, and for the same reason: **a pipe nobody drains is both invisible
//! and an unbounded buffer**, and a child whose pipe buffer fills stops.
//!
//! ## Why the deadline kills a tree rather than a process
//!
//! npm is a Node program that spawns more of them. Killing the one Flashrail
//! started leaves its children resolving a dependency tree for a build that
//! has already been abandoned, so the child is started inside a
//! [`crate::job::Job`] of its own and letting go of the job is what actually
//! ends it.

use std::time::{Duration, Instant};

use crate::helper::{drain_available, Helper, Io, SpawnError, Spec};
use crate::job::Job;

/// How a bounded run starts its program: inside the tree job it is handed,
/// and in Flashrail inside the session job too, through the core's
/// [`crate::core::Core::spawn_helper`].
pub type Start<'a> = &'a (dyn Fn(&Spec, Option<&Job>) -> Result<Helper, SpawnError> + Send + Sync);

/// The same, owned, for a start that crosses onto another thread.
pub type SharedStart =
    std::sync::Arc<dyn Fn(&Spec, Option<&Job>) -> Result<Helper, SpawnError> + Send + Sync>;

/// How much of what a program said is kept for the error message.
///
/// The tail rather than the head: a build that failed says why at the end, and
/// npm's first sixty-four kilobytes are progress bars.
pub const KEPT: usize = 64 * 1024;

/// How often the pipes are emptied and the clock looked at while the program runs.
///
/// A look rather than a reader thread per stream, the same bargain
/// [`Helper::wait_with_output`] makes: it runs only while somebody is waiting
/// on an install, never at rest. Fifty milliseconds is imperceptible as
/// progress and against a deadline measured in minutes, and a 64 KiB pipe
/// emptied that often never fills.
const POLL: Duration = Duration::from_millis(50);

/// The longest a line may be before it is cut.
///
/// A bundler that fails on a minified file will happily print the file. The
/// same cut the extension host makes on a worker's console output.
const LINE: usize = 2_000;

/// What a bounded run produced.
#[derive(Debug, Clone)]
pub struct Ran {
    /// Whether the program exited successfully.
    pub ok: bool,
    /// The tail of what it wrote, on either stream, in the order it arrived.
    pub said: String,
}

/// Runs `command` and gives up after `limit`.
///
/// `on_line` is called with each line as it arrives, on this thread, so a
/// caller can report progress without owning the plumbing. It is called for
/// stdout and stderr alike: which stream a program complains on is not
/// something the caller should have to know.
///
/// The error is the deadline having fired. A program that runs and fails is
/// `Ok` with `ok: false`, because "it refused" and "it never answered" are
/// different things and the caller says different words about them.
pub fn run(
    spec: &Spec,
    start: Start<'_>,
    limit: Duration,
    on_line: &mut dyn FnMut(&str),
) -> Result<Ran, String> {
    let mut spec = spec.clone();
    spec.stdin(Io::Null).stdout(Io::Piped).stderr(Io::Piped);

    // Started inside it, so nothing the program starts can be outside it.
    let job = Job::new();
    let mut child = start(&spec, job.as_ref())
        .map_err(|err| format!("could not start {}: {err}", named(&spec)))?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let mut out = Pending::default();
    let mut err = Pending::default();
    let started = Instant::now();
    let mut said = String::new();

    let status = loop {
        out.read(stdout.as_ref(), on_line, &mut said);
        err.read(stderr.as_ref(), on_line, &mut said);

        // A program that has closed its pipes and not exited is still
        // running, and is exactly the hang the deadline exists for.
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() >= limit => {
                end(&mut child, job);
                return Err(gave_up(&spec, limit));
            }
            Ok(None) => {
                std::thread::sleep(POLL.min(limit.saturating_sub(started.elapsed())));
            }
            Err(error) => return Err(format!("could not wait for {}: {error}", named(&spec))),
        }
    };

    // The end is the program's own, never its pipes reaching theirs: what it
    // started may hold them open. What is left in them is read for a moment.
    let drained_by = Instant::now() + crate::helper::DRAIN;
    loop {
        let open_out = out.read(stdout.as_ref(), on_line, &mut said);
        let open_err = err.read(stderr.as_ref(), on_line, &mut said);
        if (!open_out && !open_err) || Instant::now() >= drained_by {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    out.finish(on_line, &mut said);
    err.finish(on_line, &mut said);

    Ok(Ran {
        ok: status.success(),
        said,
    })
}

/// One stream's bytes that have not yet made a whole line.
#[derive(Default)]
struct Pending {
    bytes: Vec<u8>,
}

impl Pending {
    /// Reads what the pipe holds and hands over every whole line. Returns whether it is still open.
    fn read(
        &mut self,
        pipe: Option<&std::fs::File>,
        on_line: &mut dyn FnMut(&str),
        said: &mut String,
    ) -> bool {
        let open = drain_available(pipe, &mut self.bytes).unwrap_or(false);
        while let Some(at) = self.bytes.iter().position(|b| *b == b'\n') {
            let rest = self.bytes.split_off(at + 1);
            let line = std::mem::replace(&mut self.bytes, rest);
            hand_over(&line, on_line, said);
        }
        open
    }

    /// Hands over a last line that ended without a newline.
    fn finish(&mut self, on_line: &mut dyn FnMut(&str), said: &mut String) {
        if !self.bytes.is_empty() {
            let line = std::mem::take(&mut self.bytes);
            hand_over(&line, on_line, said);
        }
    }
}

/// One line, without its line ending and cut at [`LINE`] characters, to the caller and the tail.
fn hand_over(bytes: &[u8], on_line: &mut dyn FnMut(&str), said: &mut String) {
    let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
    let bytes = bytes.strip_suffix(b"\r").unwrap_or(bytes);
    let mut line = String::from_utf8_lossy(bytes).into_owned();
    line.truncate(
        line.char_indices()
            .take_while(|(at, _)| *at < LINE)
            .last()
            .map(|(at, c)| at + c.len_utf8())
            .unwrap_or(0),
    );
    on_line(&line);
    keep(said, &line);
}

/// Kills the child and everything it started.
///
/// Both halves matter. `kill` ends the one process Flashrail spawned, and dropping
/// the job closes the last handle to it, which is what the kernel takes as the
/// signal to terminate every other process inside.
fn end(child: &mut Helper, job: Option<Job>) {
    let _ = child.kill();
    drop(job);
    let _ = child.wait();
}

/// What is said when the deadline fires.
///
/// Names the program and the limit, because "the install failed" about a
/// subprocess nobody knew was involved is not something anybody can act on,
/// and a stalled network is the likeliest cause by a distance.
fn gave_up(spec: &Spec, limit: Duration) -> String {
    format!(
        "{} was still running after {} seconds, so Flashrail stopped waiting for it. \
         A slow or unreachable network is the usual reason.",
        named(spec),
        limit.as_secs()
    )
}

/// The program's own name, without the path it was found at.
fn named(spec: &Spec) -> String {
    std::path::Path::new(spec.program())
        .file_name()
        .unwrap_or(spec.program())
        .to_string_lossy()
        .into_owned()
}

/// Adds a line to the tail that is kept, dropping the front when it is full.
fn keep(said: &mut String, line: &str) {
    said.push_str(line);
    said.push('\n');

    if said.len() <= KEPT {
        return;
    }

    // On a character boundary, because the excess is measured in bytes and
    // the string is UTF-8.
    let from = said
        .char_indices()
        .find(|(at, _)| *at >= said.len() - KEPT)
        .map(|(at, _)| at)
        .unwrap_or(0);
    said.drain(..from);
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// Starts the program as a run with no supervisor does: inside its tree job only.
    fn started(spec: &Spec, tree: Option<&Job>) -> Result<Helper, SpawnError> {
        crate::helper::spawn_helper(None, tree, spec)
    }

    fn cmd(script: &str) -> Spec {
        let mut spec = Spec::new("cmd");
        spec.args(["/c", script]);
        spec
    }

    /// A child that will not finish, the way `job.rs` writes one.
    fn sleeps() -> Spec {
        cmd("ping -n 60 127.0.0.1")
    }

    /// The whole point. A deadline that does not fire is not a deadline.
    #[test]
    fn a_child_that_never_finishes_is_given_up_on() {
        let started_at = Instant::now();
        let answer = run(&sleeps(), &started, Duration::from_millis(300), &mut |_| {});

        let said = answer.expect_err("a child sleeping for a minute must not be waited for");

        assert!(
            said.contains("stopped waiting"),
            "the message has to say what happened: {said}"
        );
        assert!(said.contains("cmd"), "and name the program: {said}");
        assert!(
            started_at.elapsed() < Duration::from_secs(10),
            "it waited {:?}, which is not a deadline",
            started_at.elapsed()
        );
    }

    /// Giving up has to end the process, not stop looking at it.
    ///
    /// A run that was abandoned rather than killed leaves a program running
    /// for the rest of the session, which for npm is a dependency tree still
    /// being resolved for a build nobody wants any more.
    ///
    /// Measured by what the child still holds rather than by counting
    /// processes: `ping` keeps its output file open for as long as it lives, so
    /// the file can be taken for no sharing only once it has ended. Counting
    /// `ping.exe` on the machine was the first version and it is a test that
    /// fails when another test happens to run one at the same moment.
    #[test]
    fn giving_up_kills_the_child_rather_than_leaving_it() {
        let scratch = tempfile::tempdir().expect("a temp directory");
        let writing = scratch.path().join("still-going.txt");

        // `raw_arg`, because `args` quotes what it is given and cmd then reads
        // the redirect as part of a quoted string. The same bargain
        // `shell::cmd_line` makes, and for the same reason.
        let mut command = Spec::new("cmd");
        command
            .raw_arg("/d /s /c ")
            .raw_arg(format!("ping -n 60 127.0.0.1 > \"{}\"", writing.display()));

        run(&command, &started, Duration::from_millis(1_500), &mut |_| {})
            .expect_err("a child pinging for a minute must not be waited for");

        // The kill is asynchronous at the kernel level, so this waits for what it ends: the
        // file is opened for no sharing, which fails while any process still holds it (the
        // ping and the cmd that started it both do) and succeeds once none does. A child that
        // outlived the deadline holds it for its minute, and the 20 s only turns that into a
        // failure. A file never made is a child that never got as far as writing it.
        use std::os::windows::fs::OpenOptionsExt;
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .share_mode(0)
                .open(&writing)
            {
                Ok(_) => break,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
                Err(err) => assert!(
                    Instant::now() < until,
                    "the child still holds its output file 20 s after the deadline gave up on it, so it outlived it: {err}"
                ),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// A program that finishes inside its deadline is not disturbed by it.
    #[test]
    fn a_program_that_answers_is_left_alone() {
        let ran = run(&cmd("echo hello"), &started, Duration::from_secs(30), &mut |_| {})
            .expect("it finished");

        assert!(ran.ok);
        assert!(ran.said.contains("hello"), "got {:?}", ran.said);
    }

    /// A refusal is an answer. Only a silence is a deadline.
    #[test]
    fn a_program_that_fails_is_a_result_rather_than_an_error() {
        let ran = run(
            &cmd("echo bad 1>&2 & exit /b 3"),
            &started,
            Duration::from_secs(30),
            &mut |_| {},
        )
        .expect("it finished");

        assert!(!ran.ok, "exit code 3 is a failure");
        assert!(
            ran.said.contains("bad"),
            "what it said on stderr is what names the problem: {:?}",
            ran.said
        );
    }

    /// Lines reach the caller while the program is still running.
    #[test]
    fn every_line_is_handed_over_as_it_arrives() {
        let mut seen: Vec<String> = Vec::new();
        run(
            &cmd("echo one & echo two & echo three"),
            &started,
            Duration::from_secs(30),
            &mut |line| seen.push(line.to_string()),
        )
        .expect("it finished");

        assert_eq!(seen.len(), 3, "got {seen:?}");
        assert_eq!(seen[0].trim(), "one");
        assert_eq!(seen[2].trim(), "three");
    }

    /// A program that prints without stopping must not be held in full.
    #[test]
    fn what_is_kept_is_bounded() {
        let mut said = String::new();
        let line = "x".repeat(1_000);

        for _ in 0..200 {
            keep(&mut said, &line);
        }

        assert!(
            said.len() <= KEPT,
            "kept {} bytes of what a program said",
            said.len()
        );
        assert!(
            said.ends_with(&format!("{line}\n")),
            "the tail is what names the failure, so it is the end that is kept"
        );
    }
}
