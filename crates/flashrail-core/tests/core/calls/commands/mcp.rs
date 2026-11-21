//! `commands::mcp`: the Check button asks one server what it can do.
//!
//! The server is a stand-in of the case's own, run by the Node the repository
//! fetched; nothing else is started.

use crate::support::core_in;

/// A server that answers `initialize`, then lists two tools, one of them nameless.
const SERVER: &str = r#"
const lines = require("readline").createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const asked = JSON.parse(line);
  if (asked.id === undefined) return;
  const result = asked.method === "initialize"
    ? {}
    : { tools: [{ name: "lookup", description: "Finds a word" }, { name: "" }, { name: "plain" }] };
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: asked.id, result }) + "\n");
});
"#;

/// The form's program is started and asked; a nameless tool is dropped; an empty program is refused first.
#[test]
fn mcp_tools() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime
            .block_on(flashrail_core::commands::mcp::mcp_tools(core, "x".into(), "  ".into(), Vec::new()))
            .map(|_| ()),
        Err("Name the program that starts this server first.".to_string())
    );

    // CommonJS by its name: the repository's package.json makes a plain `.js` a module.
    let script = temp.path().join("server.cjs");
    std::fs::write(&script, SERVER).expect("a stand-in server");
    let node = flashrail_core::host::node(core).expect("Node, which the repository fetches");

    let tools = runtime
        .block_on(flashrail_core::commands::mcp::mcp_tools(
            core,
            "Words".into(),
            node.to_string_lossy().into_owned(),
            vec![script.to_string_lossy().into_owned()],
        ))
        .expect("the server answered");

    let listed: Vec<(String, String)> = tools.into_iter().map(|it| (it.name, it.description)).collect();
    assert_eq!(
        listed,
        vec![
            ("lookup".to_string(), "Finds a word".to_string()),
            ("plain".to_string(), String::new())
        ]
    );
}
