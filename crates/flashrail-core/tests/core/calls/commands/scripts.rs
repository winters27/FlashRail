//! `commands::scripts`: a script command run from the launcher, watched, and stopped.
//!
//! The scripts are batch files of the case's own in its data folder: one
//! echoes what it was given, one waits on a ping of this machine until it is
//! stopped. Nothing else is started.

use std::sync::mpsc::Receiver;
use std::time::Duration;

use flashrail_core::commands::scripts::{self, Finished, ScriptDone};
use flashrail_core::core::Core;
use flashrail_core::shell::Ended;

use crate::support::{core_in, within};

/// A batch script command titled `title` whose body is `body`.
fn script(folder: &std::path::Path, file: &str, title: &str, body: &str) -> String {
    let path = folder.join(file);
    std::fs::write(
        &path,
        format!(
            "@echo off\r\n:: @raycast.schemaVersion 1\r\n:: @raycast.title {title}\r\n:: @raycast.mode fullOutput\r\n\
             :: @raycast.argument1 {{ \"type\": \"text\", \"placeholder\": \"name\" }}\r\n{body}\r\n"
        ),
    )
    .expect("the script is written");
    path.to_string_lossy().into_owned()
}

/// Every script that ends, from now on.
fn finished(core: &'static Core) -> (flashrail_core::bus::Subscription, Receiver<Finished>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let subscription = core.bus.subscribe::<ScriptDone>(move |done| {
        let _ = tx.lock().unwrap().send(done.clone());
    });
    (subscription, rx)
}

/// The header's own word for what it asks, and nothing for a file that is not a script command.
#[test]
fn script_arguments() {
    let temp = crate::support::data_dir();
    let path = script(temp.path(), "greet.cmd", "Greet", "echo hello %1");

    assert_eq!(scripts::script_arguments(path), vec!["name".to_string()]);
    let plain = temp.path().join("notes.txt");
    std::fs::write(&plain, "@raycast.title Not one").expect("a plain file");
    assert_eq!(scripts::script_arguments(plain.to_string_lossy().into_owned()), Vec::<String>::new());
}

/// The job comes back at once, and what the script printed arrives when it ends.
#[test]
fn run_script() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (_listening, ended) = finished(core);
    // Each argument reaches cmd quoted, so `%~1` is the word itself.
    let path = script(temp.path(), "greet.cmd", "Greet", "echo hello %~1");

    let job = within(core, "the start", scripts::run_script(core, path, vec!["Ada".into()])).expect("started");

    let done = ended.recv_timeout(Duration::from_secs(30)).expect("the script ends");
    assert_eq!(done.job, job);
    assert_eq!(done.title, "Greet");
    assert_eq!(done.stdout.trim(), "hello Ada");
    assert_eq!((done.code, done.ended), (Some(0), Ended::Finished));
    assert!(!scripts::cancel_script(core, job), "an ended job is no longer running");

    let refused = within(core, "a plain file", scripts::run_script(core, temp.path().join("x.txt").to_string_lossy().into_owned(), Vec::new()));
    assert!(refused.unwrap_err().ends_with("is not a script command"));
}

/// Stopping a running job ends it as stopped; a job that is not running is no error.
#[test]
fn cancel_script() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let (_listening, ended) = finished(core);
    let path = script(temp.path(), "wait.cmd", "Wait", "ping -n 60 127.0.0.1 >nul");

    let job = within(core, "the start", scripts::run_script(core, path, Vec::new())).expect("started");
    std::thread::sleep(Duration::from_millis(300));

    assert!(scripts::cancel_script(core, job.clone()), "it was running");
    let done = ended.recv_timeout(Duration::from_secs(30)).expect("the stopped script ends");
    assert_eq!((done.job.as_str(), done.ended), (job.as_str(), Ended::Cancelled));
    assert!(!scripts::cancel_script(core, "job999".into()));
}
