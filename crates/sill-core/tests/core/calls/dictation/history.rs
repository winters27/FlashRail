//! `dictation::history`: a transcript is appended in the data folder, and the retention the settings name is applied.

use sill_core::dictation::history::{file_in, Entry};
use sill_core::dictation::models::DictationSettings;

use crate::support::core_in;

fn entry(text: &str, at: i64) -> Entry {
    Entry {
        at,
        text: text.into(),
        words: sill_core::dictation::history::count_words(text),
        spoken_ms: 1_000,
        transcribe_ms: 200,
        provider: "local".into(),
        model: "base".into(),
        app: None,
    }
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after 1970")
        .as_secs() as i64
}

#[test]
fn record() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    built.core.dictation.set_settings(DictationSettings {
        retain_days: 7,
        ..DictationSettings::default()
    });

    sill_core::dictation::history::record(built.core, &entry("from last month", now() - 30 * 86_400))
        .expect("the first is written");
    sill_core::dictation::history::record(built.core, &entry("said just now", now()))
        .expect("the second is written");

    let file = file_in(temp.path());
    let kept: Vec<String> = std::fs::read_to_string(&file)
        .expect("the history is in the data folder")
        .lines()
        .map(|line| {
            serde_json::from_str::<serde_json::Value>(line).expect("a JSON line")["text"]
                .as_str()
                .expect("a text")
                .to_string()
        })
        .collect();
    assert_eq!(
        kept,
        vec!["said just now".to_string()],
        "the seven days the dictation settings keep drop the month-old line"
    );
}
