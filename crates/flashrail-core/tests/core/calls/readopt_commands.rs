//! The crate root's `readopt_commands`: the contributed actions rebuilt from the index as it stands.

use super::adopt_commands::{counts_words, with_a_server};
use crate::support::core_in;

/// Run again, it follows the servers the preferences now name and keeps the extension half.
#[test]
fn follows_the_preferences() {
    let temp = with_a_server();
    let built = core_in(temp.path());
    let core = built.core;
    core.registry
        .update_index(|index| index.commands = vec![counts_words()]);

    core.threads
        .handle()
        .block_on(flashrail_core::readopt_commands(core));
    assert!(core.actions.get("mcp.notes.summarise").is_some());
    assert!(core.actions.get("extension.word-count.count").is_some());

    core.threads.handle().block_on(async {
        core.prefs.inner.lock().await.mcp.servers.clear();
    });
    core.threads
        .handle()
        .block_on(flashrail_core::readopt_commands(core));
    assert!(
        core.actions.get("mcp.notes.summarise").is_none(),
        "a server taken out of the preferences contributes nothing"
    );
    assert!(
        core.actions.get("extension.word-count.count").is_some(),
        "and the extension half is rebuilt with it"
    );
    assert_eq!(core.registry.index().commands.len(), 1, "the index's commands are unchanged");
}
