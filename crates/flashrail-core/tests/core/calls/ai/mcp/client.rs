//! `ai::mcp::client`: asking a configured MCP server one thing.

use crate::support::core_in;

/// A server that answers `initialize` and every request with one line of text.
const SERVER: &str = r#"
const lines = require("readline").createInterface({ input: process.stdin });
lines.on("line", (line) => {
  const asked = JSON.parse(line);
  if (asked.id === undefined) return;
  const result = asked.method === "initialize"
    ? {}
    : { content: [{ type: "text", text: "the answer to " + asked.params.name }] };
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id: asked.id, result }) + "\n");
});
"#;

/// A call starts the server through the function it is handed, inside a tree
/// job of its own, speaks the handshake and the question over its pipes, and
/// hands back what the tool said.
#[test]
fn call() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    // CommonJS by its name: the repository's package.json makes a plain `.js` a module.
    let script = temp.path().join("server.cjs");
    std::fs::write(&script, SERVER).expect("a stand-in server");
    let node = flashrail_core::host::node(built.core).expect("Node, which the repository fetches");

    let trees = std::sync::Mutex::new(Vec::new());
    let start = |spec: &flashrail_core::helper::Spec, tree: Option<&flashrail_core::job::Job>| {
        trees.lock().unwrap().push(tree.is_some());
        built.core.spawn_helper_async(spec, tree)
    };
    let args = vec![script.to_string_lossy().into_owned()];
    let program = flashrail_core::ai::mcp::client::Program {
        name: "stand-in",
        command: &node.to_string_lossy(),
        args: &args,
    };

    let said = built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::ai::mcp::client::call(
            &start,
            program,
            "lookup",
            serde_json::json!({}),
        ));

    assert_eq!(said, Ok("the answer to lookup".to_string()));
    assert_eq!(
        *trees.lock().unwrap(),
        vec![true],
        "one server, in a tree job of its own"
    );
}
