//! The crate root's `reload_scripts`: the script folders the preferences name, read into the index.

use std::time::{Duration, Instant};

use crate::support::core_in;

const HELLO: &str = "#!/bin/bash\n\
# @raycast.schemaVersion 1\n\
# @raycast.title Say hello\n\
# @raycast.mode fullOutput\n\
\n\
echo hello\n";

/// The titles of the scripts the index holds, once `wanted` of them are there or ten seconds pass.
fn scripts_once(core: &'static flashrail_core::core::Core, wanted: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let titles: Vec<String> = core
            .registry
            .index()
            .scripts
            .iter()
            .map(|one| one.title.clone())
            .collect();
        if titles.len() == wanted || Instant::now() > deadline {
            return titles;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// On, the folder's script is a row; switched off, the rows go.
#[test]
fn reads_the_folders_the_preferences_name() {
    let temp = crate::support::data_dir();
    let folder = temp.path().join("scripts");
    std::fs::create_dir_all(&folder).expect("the folder");
    std::fs::write(folder.join("hello.sh"), HELLO).expect("the script");
    std::fs::write(folder.join("notes.txt"), HELLO).expect("not a script");
    std::fs::write(
        temp.path().join("preferences.json"),
        serde_json::json!({ "scripts": { "enabled": true, "folders": [folder] } }).to_string(),
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let core = built.core;

    flashrail_core::reload_scripts(core);
    assert_eq!(scripts_once(core, 1), vec!["Say hello".to_string()]);

    core.threads.handle().block_on(async {
        core.prefs.inner.lock().await.scripts.enabled = false;
    });
    flashrail_core::reload_scripts(core);
    assert_eq!(scripts_once(core, 0), Vec::<String>::new(), "switched off, nothing is read");
}
