/**
 * The native crates cannot reach Tauri or WebView2.
 *
 * One convenient dependency is enough to pull Tauri back into a crate that is
 * meant to be free of it, and `cargo tree -i` cannot say so: it exits 101
 * both when the crate is absent and on a typo. So this walks, from each root in
 * `scripts/deps-gate.json`, the graph a build of that root alone resolves for the Windows target
 * over normal and build edges with every feature of the root on (`shipped-graph.mjs`: no feature
 * only a test turns on, and no other workspace crate's), and fails on any package named
 * `tauri` or `tauri-*` (`tauri-utils` and `tauri-macros` included, which
 * reach none of the others), `tao`, `wry` or `webview2-com*`.
 *
 * A root that still depends on Tauri waits in the file's `pending` with its
 * reason, and is walked for its `alsoForbidden` names only: `flashrail-core` may
 * reach Tauri until the brain leaves it, but never GPUI. When it moves into
 * `roots`, the Tauri names apply to it as well.
 *
 * An `alsoForbidden` name ending in `*` forbids every package that starts with
 * the text before it.
 *
 * It first checks the compiler. rust-toolchain.toml names an exact release;
 * this catches a different build reaching the PATH (a cargo run outside the
 * repository's root, an override, a toolchain file edited without this line).
 * `TESTED_RUSTC` is the build the code was tested on; moving to another is a
 * change to this line and to rust-toolchain.toml together.
 *
 * Run: node scripts/deps-gate.mjs
 */
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { selfTests as graphSelfTests, shippedGraph } from "./shipped-graph.mjs";

const root = resolve(import.meta.dirname, "..");

export const TESTED_RUSTC = "rustc 1.100.1 (20ddd0171 2026-11-25)";

export function forbidden(name) {
  return name === "tauri" || name.startsWith("tauri-") || name === "tao" || name === "wry" || name.startsWith("webview2-com");
}

function named(name, patterns) {
  return patterns.some((one) => (one.endsWith("*") ? name.startsWith(one.slice(0, -1)) : name === one));
}

/**
 * Walks one root; returns how many packages it reached and the forbidden ones, each with its path.
 * `{ tauri: false }` checks only the `extra` names, for a root still in `pending`.
 */
export function walk(meta, rootName, extra = [], allow = [], { tauri = true } = {}) {
  const byId = new Map(meta.packages.map((one) => [one.id, one]));
  const nodes = new Map(meta.resolve.nodes.map((one) => [one.id, one]));
  const start = meta.packages.find((one) => one.name === rootName && meta.workspace_members.includes(one.id));
  if (!start) return { reached: 0, hits: [`${rootName} is not a workspace member`] };

  const parent = new Map([[start.id, null]]);
  const queue = [start.id];
  while (queue.length) {
    const id = queue.shift();
    for (const dep of nodes.get(id)?.deps ?? []) {
      const kinds = dep.dep_kinds ?? [];
      if (!kinds.some((kind) => kind.kind === null || kind.kind === "build")) continue;
      if (parent.has(dep.pkg)) continue;
      parent.set(dep.pkg, id);
      queue.push(dep.pkg);
    }
  }

  const hits = [];
  for (const id of parent.keys()) {
    const name = byId.get(id)?.name ?? id;
    if (!(tauri && forbidden(name)) && !named(name, extra)) continue;
    if (allow.some((entry) => entry.root === rootName && entry.name === name)) continue;
    const chain = [];
    for (let at = id; at !== null; at = parent.get(at)) chain.unshift(byId.get(at)?.name ?? at);
    hits.push(`${rootName} reaches ${name}: ${chain.join(" -> ")}`);
  }
  return { reached: parent.size, hits };
}

/**
 * A walk that reached fewer packages than its root's committed minimum read the
 * graph wrong (an edge kind renamed, say) and checked almost nothing. `reached`
 * counts the root itself, so a minimum of 1 can never fail: the minimum is set
 * from a measured count once the crate has dependencies.
 */
export function tooFew(reached, minimum) {
  return reached < minimum;
}

/**
 * Checks every root and every pending root of `config` against the graph.
 * Returns the problems, and one line per root saying how far its walk reached.
 */
export function judge(meta, config) {
  // One graph for every root, or each root's own.
  const graphOf = typeof meta === "function" ? meta : () => meta;
  const problems = [];
  const notes = [];
  for (const name of config.roots) {
    const { reached, hits } = walk(graphOf(name), name, config.alsoForbidden?.[name] ?? [], config.allow ?? []);
    const minimum = config.minimums?.[name];
    if (minimum === undefined) {
      problems.push(`${name}: scripts/deps-gate.json has no minimum for it`);
    } else if (tooFew(reached, minimum)) {
      problems.push(`${name}: the walk reached ${reached} packages, fewer than its committed ${minimum}, so it checked almost nothing`);
    }
    problems.push(...hits);
    notes.push(`${name} reaches ${reached} packages`);
  }
  for (const [name, reason] of Object.entries(config.pending ?? {})) {
    const extra = config.alsoForbidden?.[name] ?? [];
    if (!extra.length) {
      problems.push(`${name}: pending with no alsoForbidden names, so its walk would check nothing`);
      continue;
    }
    const { reached, hits } = walk(graphOf(name), name, extra, config.allow ?? [], { tauri: false });
    problems.push(...hits);
    notes.push(`${name} reaches ${reached} packages, checked for ${extra.join(", ")} only: ${reason}`);
  }
  return { problems, notes };
}

/** The self-tests: one per name class, a normal `tauri-utils` among them, a dev edge that is not followed, and a walk under its minimum. */
export function selfTests() {
  const meta = (edges) => {
    const names = [...new Set(edges.flat().filter((one) => typeof one === "string"))];
    return {
      packages: names.map((name) => ({ id: name, name })),
      workspace_members: ["root"],
      resolve: {
        nodes: names.map((name) => ({
          id: name,
          deps: edges.filter(([from]) => from === name).map(([, to, kind]) => ({ pkg: to, dep_kinds: [{ kind }] })),
        })),
      },
    };
  };
  const cases = [
    ["tauri", meta([["root", "a", null], ["a", "tauri", null]]), [], true],
    ["tauri-utils as a normal dependency", meta([["root", "tauri-utils", null]]), [], true],
    ["tao through a build edge", meta([["root", "b", "build"], ["b", "tao", null]]), [], true],
    ["wry", meta([["root", "wry", null]]), [], true],
    ["webview2-com-sys", meta([["root", "webview2-com-sys", null]]), [], true],
    ["a dev edge is not followed", meta([["root", "wry", "dev"]]), [], false],
    ["gpui-kit where it is also forbidden", meta([["root", "x", null], ["x", "gpui-kit", null]]), ["gpui-kit"], true],
    ["clean", meta([["root", "serde", null]]), [], false],
  ];
  const missed = cases.filter(([, graph, extra, want]) => (walk(graph, "root", extra).hits.length > 0) !== want).map(([name]) => name);
  const small = walk(meta([["root", "a", null]]), "root").reached;
  if (!tooFew(small, small + 1) || tooFew(small, small)) missed.push("a walk under its committed minimum");

  // A pending root is walked for its own names: GPUI fails it, Tauri does not.
  const pendingConfig = { roots: [], pending: { root: "waits" }, alsoForbidden: { root: ["gpui-pre", "gpui-kit*"] } };
  const pending = [
    ["a pending root reaching gpui-kit", meta([["root", "x", null], ["x", "gpui-kit", null]]), true],
    ["a pending root reaching gpui-kit-assets by the pattern", meta([["root", "gpui-kit-assets", null]]), true],
    ["a pending root reaching tauri", meta([["root", "x", null], ["x", "tauri", null]]), false],
  ];
  for (const [name, graph, want] of pending) {
    if ((judge(graph, pendingConfig).problems.length > 0) !== want) missed.push(name);
  }
  if (!judge(meta([["root", "a", null]]), { roots: [], pending: { root: "waits" } }).problems.length) {
    missed.push("a pending root with no alsoForbidden names");
  }
  return missed;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const missed = selfTests();
  if (missed.length) {
    for (const name of missed) console.error(`  deps-gate self-test "${name}" got the wrong answer`);
    process.exit(1);
  }

  const rustc = spawnSync("rustc", ["--version"], { cwd: root, encoding: "utf8" });
  const compiler = (rustc.stdout ?? "").trim();
  if (rustc.status !== 0 || compiler !== TESTED_RUSTC) {
    console.error(`  the compiler is "${compiler || (rustc.stderr ?? String(rustc.error)).trim()}"; this tree is tested on ${TESTED_RUSTC}`);
    process.exit(1);
  }
  console.log(`deps-gate: ${compiler}`);

  const config = JSON.parse(readFileSync(join(root, "scripts", "deps-gate.json"), "utf8"));
  const graphMissed = graphSelfTests();
  if (graphMissed.length) {
    for (const name of graphMissed) console.error(`  shipped-graph self-test: ${name}`);
    process.exit(1);
  }
  // Only the edges the Windows build compiles (the lock also lists every other platform's
  // dependencies, such as GPUI's Linux backend), each root's graph read once.
  const graphs = new Map();
  const graphOf = (name) => {
    if (!graphs.has(name)) {
      try {
        graphs.set(name, shippedGraph(root, [name], { edges: "normal,build", allFeatures: true }));
      } catch (e) {
        console.error(`  ${e.message}`);
        process.exit(1);
      }
    }
    return graphs.get(name);
  };

  const { problems, notes } = judge(graphOf, config);
  for (const note of notes) console.log(`deps-gate: ${note}`);
  for (const problem of problems) console.error(`  ${problem}`);
  if (problems.length) {
    console.error(`\n${problems.length} dependency problem(s)`);
    process.exit(1);
  }
  console.log("dependency gate passed");
}
