//! `actions::mcp`: a contributed tool finds its server in the preferences the core holds when it runs.

use sill_core::action::ActionCtx;

use crate::support::core_in;

#[test]
fn configured() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "mcp": { "servers": [
            { "name": "files", "command": "npx.cmd", "args": ["-y", "server-files"] },
            { "name": "notes", "command": "notes-server.exe" }
        ] } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let ctx = ActionCtx::new(built.core);
    let run = |name: &str| {
        built
            .core
            .threads
            .handle()
            .block_on(sill_core::actions::mcp::configured(&ctx, name))
    };

    let found = run("notes").expect("a configured server is found");
    assert_eq!(
        (found.name.as_str(), found.command.as_str(), found.args.len()),
        ("notes", "notes-server.exe", 0),
        "the server under that name, as the person described it"
    );
    assert_eq!(
        run("gone").err().as_deref(),
        Some("gone is no longer set up as an MCP server"),
        "a server taken out since the panel was drawn is refused"
    );
}
