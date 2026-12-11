//! Downloading and verifying a large file.
//!
//! Both things dictation installs are big: the smallest model is 74 MB and
//! the default is 465 MB. So the download streams to disk rather than into
//! memory, reports progress as it goes, and is checked against a published
//! digest before anything is moved into place. A truncated model does not
//! fail loudly, it loads and transcribes gibberish.

use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

use crate::dictation::error::{DictationError, Result};

/// No whole-request timeout: a 465 MB model on a slow connection legitimately
/// takes minutes, and a ceiling here would cancel it at the worst moment.
/// The connect timeout is what bounds an unreachable host.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Longest gap allowed between bytes arriving. This is the useful timeout for
/// a long transfer: it catches a stalled connection without punishing a slow
/// but working one.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .read_timeout(READ_TIMEOUT)
        .build()
        .expect("a download client with timeouts must build")
}

/// How often a download reports its progress at most. Each report is an event
/// that redraws whatever shows it, and a network chunk is only a few KB.
pub const PROGRESS_EVERY: Duration = Duration::from_millis(50);

/// Lets a progress report through at most once per `every`.
#[derive(Debug)]
pub struct Throttle {
    every: Duration,
    last: Option<Instant>,
}

impl Throttle {
    pub fn new(every: Duration) -> Self {
        Self { every, last: None }
    }

    /// Whether a report at `now` goes out, counting it as sent when it does.
    pub fn due(&mut self, now: Instant) -> bool {
        let due = self
            .last
            .is_none_or(|last| now.saturating_duration_since(last) >= self.every);
        if due {
            self.last = Some(now);
        }
        due
    }
}

/// Streams `url` into `destination`, calling `progress(downloaded, total)`.
///
/// `total` is 0 when the server sends no content length. Callers that know
/// the published size should prefer it over rendering an unknown total as a
/// full progress bar.
pub async fn download_to(
    client: &reqwest::Client,
    url: &str,
    destination: &Path,
    progress: impl FnMut(u64, u64),
) -> Result<()> {
    download_until(client, url, destination, &AtomicBool::new(false), progress).await
}

/// [`download_to`], ending early with [`DictationError::Stopped`] once `stop`
/// is raised, and deleting what it had written.
///
/// Progress is reported at most once per [`PROGRESS_EVERY`], and always for
/// the last byte.
pub async fn download_until(
    client: &reqwest::Client,
    url: &str,
    destination: &Path,
    stop: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<()> {
    if stop.load(Ordering::Relaxed) {
        return Err(DictationError::Stopped);
    }
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|e| DictationError::Network(format!("Could not reach {url}: {e}")))?;

    if !response.status().is_success() {
        return Err(DictationError::Network(format!(
            "{url} answered {}",
            response.status()
        )));
    }

    let total = response.content_length().unwrap_or(0);
    let mut file = std::fs::File::create(destination)?;
    let mut downloaded = 0u64;
    let mut stream = response.bytes_stream();
    let mut throttle = Throttle::new(PROGRESS_EVERY);

    while let Some(chunk) = stream.next().await {
        if stop.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(destination);
            return Err(DictationError::Stopped);
        }
        let chunk =
            chunk.map_err(|e| DictationError::Network(format!("Transfer interrupted: {e}")))?;
        file.write_all(&chunk)?;
        downloaded += chunk.len() as u64;
        if throttle.due(Instant::now()) {
            progress(downloaded, total);
        }
    }

    file.flush()?;
    progress(downloaded, total);
    Ok(())
}

/// Hex sha256 of a file, read in blocks so a 1.5 GB model never lands in RAM.
pub fn digest_of(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// Checks `path` against `expected`, deleting it when it does not match.
///
/// The file is removed on failure rather than left behind: a bad download
/// that stays on disk is indistinguishable from a good one to anything that
/// only checks whether the path exists, and every "is it installed" check
/// does exactly that.
pub fn verify(path: &Path, expected: &str) -> Result<()> {
    let expected = expected.strip_prefix("sha256:").unwrap_or(expected);
    let actual = digest_of(path)?;

    if actual.eq_ignore_ascii_case(expected) {
        return Ok(());
    }

    let _ = std::fs::remove_file(path);
    // The digests go to the log, where somebody diagnosing it can use them.
    // In the sentence on screen they are two lines of hex nobody reads.
    crate::say!("checksum mismatch for {}: expected {expected}, got {actual}", path.display());
    Err(DictationError::Validation(
        "The download did not match its published checksum, so it was discarded.".to_string(),
    ))
}

/// Moves `staged` onto `destination` through a same-directory rename.
///
/// The staging file has to be a sibling of the destination, or the rename
/// crosses a filesystem boundary and stops being atomic.
pub fn commit(staged: &Path, destination: &Path) -> Result<()> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::rename(staged, destination) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(staged);
            Err(DictationError::Io(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn temp_file(contents: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("payload.bin");
        let mut file = std::fs::File::create(&path).expect("create");
        file.write_all(contents).expect("write");
        (dir, path)
    }

    /// sha256 of the empty string, the one digest that is easy to look up.
    const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

    #[test]
    fn the_digest_matches_a_known_value() {
        let (_dir, path) = temp_file(b"");
        assert_eq!(digest_of(&path).expect("digest"), EMPTY_SHA256);
    }

    #[test]
    fn a_matching_digest_passes_with_or_without_the_prefix() {
        let (_dir, path) = temp_file(b"");
        verify(&path, EMPTY_SHA256).expect("bare digest");
        verify(&path, &format!("sha256:{EMPTY_SHA256}")).expect("prefixed digest");
        assert!(path.is_file(), "a good file must survive verification");
    }

    #[test]
    fn a_mismatch_deletes_the_file() {
        // The whole point: a bad download left on disk looks installed to
        // every "does the path exist" check in the module.
        let (_dir, path) = temp_file(b"not empty");
        let err = verify(&path, EMPTY_SHA256).expect_err("must reject");

        assert!(!path.exists(), "a bad download must not be left behind");
        assert!(
            err.to_string().contains("checksum"),
            "the message should say why, got {err}"
        );
    }

    #[test]
    fn progress_goes_out_at_most_once_per_interval() {
        let start = Instant::now();
        let mut throttle = Throttle::new(PROGRESS_EVERY);
        assert!(throttle.due(start), "the first report always goes out");
        assert!(!throttle.due(start + Duration::from_millis(10)));
        assert!(!throttle.due(start + Duration::from_millis(49)));
        assert!(throttle.due(start + PROGRESS_EVERY));
        assert!(!throttle.due(start + PROGRESS_EVERY + Duration::from_millis(1)));
    }

    #[test]
    fn a_raised_stop_refuses_before_reaching_the_network() {
        let dir = tempfile::tempdir().expect("temp dir");
        let destination = dir.path().join(".model.partial");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime.block_on(download_until(
            &client(),
            "http://127.0.0.1:9/never-asked",
            &destination,
            &AtomicBool::new(true),
            |_, _| panic!("a stopped download reports nothing"),
        ));
        assert!(
            matches!(outcome, Err(DictationError::Stopped)),
            "got {outcome:?}"
        );
        assert!(!destination.exists());
    }

    #[test]
    fn committing_moves_the_file_and_creates_the_directory() {
        let dir = tempfile::tempdir().expect("temp dir");
        let staged = dir.path().join(".model.partial");
        std::fs::write(&staged, b"payload").expect("write");

        let destination = dir.path().join("models").join("model.bin");
        commit(&staged, &destination).expect("commit");

        assert!(!staged.exists(), "the staging file is consumed");
        assert_eq!(std::fs::read(&destination).expect("read"), b"payload");
    }
}
