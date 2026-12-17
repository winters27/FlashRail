//! Entry point for `flashrail-dictation.exe`.
//!
//! Reads framed requests from stdin, writes framed responses to stdout, and
//! logs diagnostics only to stderr.

fn main() {
    flashrail_dictation::worker::run_stdio();
}
