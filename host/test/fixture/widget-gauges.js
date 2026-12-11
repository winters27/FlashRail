/**
 * Stands in for a widget bundle as `ray build` would emit it, shaped like Pokédex's "Pokémon of
 * the Day": one gauge with an empty state and an action panel whose first action opens a page.
 */
const React = require("react");
const { Widget, ActionPanel, Action } = require("@raycast/api");

module.exports.default = function PokemonOfTheDay() {
  return React.createElement(
    Widget.Gauges,
    {
      isLoading: false,
      actions: React.createElement(
        ActionPanel,
        null,
        React.createElement(Action.OpenInBrowser, {
          title: "Open in Pokédex",
          url: "https://www.pokemon.com/us/pokedex/infernape",
        }),
      ),
    },
    React.createElement(Widget.Gauges.Item, {
      id: "392",
      title: "Infernape",
      subtitle: "#0392 · Fire / Fighting",
      fraction: 1,
      color: "#e56c3e",
    }),
    React.createElement(Widget.EmptyState, { title: "Pokémon of the Day" }),
  );
};
