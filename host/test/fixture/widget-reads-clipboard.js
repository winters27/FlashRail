/**
 * Stands in for a widget that reads the clipboard: once as it refreshes, and again from its
 * action. Draws what the last read came to.
 */
const React = require("react");
const { Widget, ActionPanel, Action, Clipboard } = require("@raycast/api");

function read() {
  return Clipboard.readText().then(
    (text) => (text === undefined ? "empty" : "read"),
    () => "refused",
  );
}

module.exports.default = function ClipboardPeek() {
  const [said, setSaid] = React.useState("waiting");
  React.useEffect(() => {
    void read().then(setSaid);
  }, []);
  return React.createElement(
    Widget.Stats,
    {
      isLoading: said === "waiting",
      actions: React.createElement(
        ActionPanel,
        null,
        React.createElement(Action, {
          title: "Read Again",
          onAction: () => void read().then(setSaid),
        }),
      ),
    },
    React.createElement(Widget.Stats.Item, { title: "Clipboard", value: said }),
  );
};
