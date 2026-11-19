/**
 * The crate graph a build of some workspace crates resolves for Windows, with only the features
 * that build turns on.
 *
 * `cargo metadata` resolves the whole workspace at once, dev-dependencies included, so a feature
 * only a test turns on (GPUI's `test-support`, say) shows as a normal edge of a crate that ships,
 * and the packages that feature brings in look shipped. `cargo tree` resolves features for the
 * edge kinds it is asked to show: with dev edges left out it resolves as a build without tests
 * does. So the graph is read from `cargo tree --prefix depth` and laid over `cargo metadata`'s
 * packages, which carry each crate's licence, source and targets.
 *
 * The answer has metadata's shape (`packages`, `workspace_members`, `resolve.nodes` with each
 * edge's `dep_kinds`), every edge given as a normal one, so a walk written for metadata reads it
 * unchanged.
 */
import { spawnSync } from "node:child_process";

export const TARGET = "x86_64-pc-windows-msvc";

/**
 * The edges in `cargo tree --prefix depth -f "{p}"` output, as `[from, to]` pairs of
 * `"name version"` keys, and every key named. A line repeated with ` (*)` was expanded earlier,
 * so its children are already counted.
 */
export function treeEdges(text) {
  const edges = [];
  const keys = new Set();
  const stack = [];
  for (const line of text.split(/\r?\n/)) {
    const found = /^(\d+)(\S+) v(\S+)/.exec(line);
    if (!found) continue;
    const depth = Number(found[1]);
    const key = `${found[2]} ${found[3]}`;
    keys.add(key);
    stack[depth] = key;
    stack.length = depth + 1;
    if (depth > 0) edges.push([stack[depth - 1], key]);
  }
  return { edges, keys };
}

/** Metadata's shape over the edges `treeEdges` read, its packages matched by name and version. */
export function overlay(meta, tree) {
  const byKey = new Map();
  for (const one of meta.packages) {
    const key = `${one.name} ${one.version}`;
    if (byKey.has(key)) throw new Error(`two packages are ${key}; the tree cannot tell them apart`);
    byKey.set(key, one.id);
  }
  const id = (key) => {
    const found = byKey.get(key);
    if (!found) throw new Error(`cargo tree names ${key}, which cargo metadata does not list`);
    return found;
  };
  const deps = new Map([...tree.keys].map((key) => [id(key), new Set()]));
  for (const [from, to] of tree.edges) deps.get(id(from)).add(id(to));
  return {
    packages: meta.packages.filter((one) => deps.has(one.id)),
    workspace_members: meta.workspace_members,
    resolve: {
      nodes: [...deps].map(([from, to]) => ({
        id: from,
        deps: [...to].map((pkg) => ({ pkg, dep_kinds: [{ kind: null }] })),
      })),
    },
  };
}

function cargo(root, args) {
  const run = spawnSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 30 });
  if (run.status !== 0) {
    throw new Error(`cargo ${args[0]} exited ${run.status}: ${(run.stderr ?? String(run.error)).trim()}`);
  }
  return run.stdout;
}

/**
 * The graph a build of `crates` resolves for Windows over `edges` (`"normal"` or
 * `"normal,build"`), with every feature of those crates on when `allFeatures` is set.
 */
export function shippedGraph(root, crates, { edges = "normal", allFeatures = false } = {}) {
  const meta = JSON.parse(
    cargo(root, ["metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET]),
  );
  const args = ["tree", "--locked", "-e", edges, "--target", TARGET, "--prefix", "depth", "-f", "{p}"];
  if (allFeatures) args.push("--all-features");
  for (const name of crates) args.push("-p", name);
  return overlay(meta, treeEdges(cargo(root, args)));
}

/** The module's own cases; an empty list when every one holds. */
export function selfTests() {
  const missed = [];
  const text = ["0app v1.0.0 (C:\\x)", "1a v1.0.0", "2b v2.0.0", "1c v1.0.0 (proc-macro)", "2a v1.0.0 (*)", "1b v2.0.0 (*)", ""].join("\n");
  const tree = treeEdges(text);
  const pairs = tree.edges.map((pair) => pair.join(">")).join(",");
  if (pairs !== "app 1.0.0>a 1.0.0,a 1.0.0>b 2.0.0,app 1.0.0>c 1.0.0,c 1.0.0>a 1.0.0,app 1.0.0>b 2.0.0") {
    missed.push(`the tree's edges read as ${pairs}`);
  }
  const meta = {
    packages: ["app 1.0.0", "a 1.0.0", "b 2.0.0", "c 1.0.0", "unshipped 1.0.0"].map((key) => {
      const [name, version] = key.split(" ");
      return { id: `id-${name}`, name, version };
    }),
    workspace_members: ["id-app"],
  };
  const graph = overlay(meta, tree);
  if (graph.packages.some((one) => one.name === "unshipped")) missed.push("a package off the tree was kept");
  const app = graph.resolve.nodes.find((one) => one.id === "id-app");
  if (app?.deps.map((one) => one.pkg).sort().join(",") !== "id-a,id-b,id-c") missed.push("the root's edges were not all read");
  try {
    overlay({ packages: [], workspace_members: [] }, tree);
    missed.push("a key metadata does not list was accepted");
  } catch {
    // Refused, as it should be.
  }
  return missed;
}
