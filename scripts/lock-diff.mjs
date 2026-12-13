/**
 * The lock moves only where a commit says it does.
 *
 * Adding a crate re-resolves the graph, and cargo is free to move a shared
 * crate to a newer version on the way: adding GPUI to a copy of this lock
 * moved seven `icu_*` crates, `toml`, `yoke` and `zerovec` without a word. So
 * every (name, version) that leaves the lock must be named in
 * `scripts/lock-moves.json` with its reason; Tauri's crates, `wry`, `tao`,
 * `webview2-com*`, `windows` and every `windows-*` crate may not move at all, and a new
 * version of one beside them is allowed only as a listed `additions` entry; an unchanged
 * (name, version) may not change its source or checksum, but a crate `vendored`
 * names may move from the registry to its path copy under vendor/; the workspace's own
 * crates move together at a release and need no entry; and a `[patch]` that
 * matched nothing, which cargo reports only as a warning while it quietly
 * builds the registry copy, fails here.
 *
 * Every step of the lock's history since a fixed commit is judged, not only
 * the newest: the lock at `base` (in `scripts/lock-moves.json`), then the lock
 * at each later commit that changed it, oldest first, then the working lock,
 * each against the one before it. `moves` is cumulative, so one file names
 * every step's moves. CI checks out the whole history for this. Before the
 * workspace the lock lived at `src-tauri/Cargo.lock`, and history is read
 * there when the root has none.
 *
 * Run: node scripts/lock-diff.mjs
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { pathToFileURL } from "node:url";

const root = resolve(import.meta.dirname, "..");

/** Names whose (name, version) set never changes on this plan's steps. */
export function isProtected(name) {
  return (
    name.startsWith("tauri") ||
    name === "wry" ||
    name === "tao" ||
    name.startsWith("webview2-com") ||
    name === "windows" ||
    name.startsWith("windows-")
  );
}

/** A workspace crate still in `packages` at another version, which is what a release's bump does. */
function releaseBump(one, packages) {
  return !one.source && one.name.startsWith("flashrail-") && packages.some((other) => other.name === one.name && !other.source);
}

/** The `[[package]]` blocks of a lock, and whether it has `[[patch.unused]]`. */
export function parseLock(text) {
  const packages = [];
  let patchUnused = false;
  let current = null;
  for (const raw of text.split(/\r?\n/)) {
    const line = raw.trim();
    if (line === "[[package]]") {
      current = {};
      packages.push(current);
      continue;
    }
    if (line.startsWith("[[patch.unused]]")) {
      patchUnused = true;
      current = null;
      continue;
    }
    if (line.startsWith("[")) {
      current = null;
      continue;
    }
    if (!current) continue;
    const field = line.match(/^(name|version|source|checksum) = "([^"]*)"$/);
    if (field) current[field[1]] = field[2];
  }
  return { packages, patchUnused };
}

/** Every change from `before` to `after` that `moves` does not allow. */
export function compare(before, after, moves) {
  const key = (one) => `${one.name} ${one.version}`;
  const was = new Map(before.packages.map((one) => [key(one), one]));
  const now = new Map(after.packages.map((one) => [key(one), one]));
  const renames = moves.renames ?? [];
  const moved = moves.moves ?? [];
  const removals = moves.removals ?? [];
  const found = [];

  const vendoredHere = moves.vendored ?? [];
  for (const [name, one] of was) {
    const still = now.get(name);
    if (still) {
      // A crate the commit names as vendored moves from the registry to its path copy, the
      // same version; `vendored` then holds it there.
      const toVendor =
        one.source?.startsWith("registry+") &&
        !still.source &&
        vendoredHere.some((entry) => entry.name === one.name && entry.version === one.version);
      if (toVendor) continue;
      if ((one.source ?? "") !== (still.source ?? "")) {
        found.push(`${name} changed its source from ${one.source ?? "a path"} to ${still.source ?? "a path"}`);
      } else if ((one.checksum ?? "") !== (still.checksum ?? "")) {
        found.push(`${name} changed its checksum, so the same version is now different bytes`);
      }
      continue;
    }
    const named = removals.some((entry) => entry.name === one.name && entry.from === one.version);
    // A protected crate may leave the lock when the commit that removes it
    // names the removal, as removing Tauri does; it may never move or enter.
    if (isProtected(one.name)) {
      if (!named) found.push(`${name} left the lock; ${one.name} leaves only where scripts/lock-moves.json names its removal`);
      continue;
    }
    const allowed =
      named ||
      releaseBump(one, after.packages) ||
      moved.some((entry) => entry.name === one.name && entry.from === one.version && now.has(`${one.name} ${entry.to}`)) ||
      renames.some((entry) => entry.from === one.name && now.has(`${entry.to} ${one.version}`));
    if (!allowed) found.push(`${name} left the lock, and scripts/lock-moves.json does not name it`);
  }

  const additions = moves.additions ?? [];
  for (const [name, one] of now) {
    if (was.has(name)) continue;
    if (!isProtected(one.name)) continue;
    if (additions.some((entry) => entry.name === one.name && entry.to === one.version)) continue;
    found.push(`${name} entered the lock; ${one.name} never moves on this plan's steps, and scripts/lock-moves.json lists no addition of it`);
  }

  if (after.patchUnused) {
    found.push("Cargo.lock has [[patch.unused]]: a [patch] entry matched nothing, so cargo builds the registry copy instead");
  }

  return found;
}

/**
 * Every problem along a history of locks, each pair judged by `compare`.
 * `steps` is `[{ where, lock }]`, oldest first; a problem names the pair it is in.
 */
export function compareChain(steps, moves) {
  const found = [];
  for (let at = 1; at < steps.length; at += 1) {
    for (const one of compare(steps[at - 1].lock, steps[at].lock, moves)) {
      found.push(`${steps[at - 1].where} to ${steps[at].where}: ${one}`);
    }
  }
  return found;
}

/** The vendored crates' versions out of `vendor/gpui.json`, whichever shape its `crates` takes. */
export function vendoredVersions(record) {
  const crates = record.crates ?? [];
  if (Array.isArray(crates)) return crates.map((one) => ({ name: one.name ?? one.crate, version: one.version }));
  return Object.entries(crates).map(([name, one]) => ({ name, version: one.version }));
}

/** Once the lock names a vendored crate, it is the path copy at the recorded version, never the registry's. */
export function vendored(after, record) {
  const found = [];
  for (const { name, version } of record) {
    for (const one of after.packages.filter((entry) => entry.name === name)) {
      if (one.source) {
        found.push(`${name} ${one.version} comes from ${one.source}, not from vendor/, so the hunks are not in the build`);
      } else if (one.version !== version) {
        found.push(`${name} is ${one.version} in the lock and ${version} in its vendor/ record`);
      }
    }
  }
  return found;
}

function git(args) {
  return spawnSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

/** The lock at a revision: the root's, or before the workspace existed, the frozen app's. */
function lockAt(rev) {
  for (const path of ["Cargo.lock", "src-tauri/Cargo.lock"]) {
    const shown = git(["show", `${rev}:${path}`]);
    if (shown.status === 0) return { text: shown.stdout, where: `${rev}:${path}` };
  }
  return null;
}

/** Each rule handed the fault it exists for; any that misses fails the run. */
export function selfTests() {
  const lock = (rows, unused = false) => ({ packages: rows.map(([name, version, source, checksum]) => ({ name, version, source, checksum })), patchUnused: unused });
  const reg = "registry+https://github.com/rust-lang/crates.io-index";
  const base = lock([["serde", "1.0.0", reg, "aa"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]);
  const none = { renames: [], moves: [], removals: [] };
  const cases = [
    ["unchanged", compare(base, base, none), false],
    ["a crate added", compare(base, lock([...base.packages.map((one) => [one.name, one.version, one.source, one.checksum]), ["gpui-kit", "0.10.0", reg, "cc"]]), none), false],
    ["an unlisted move", compare(base, lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), none), true],
    ["a listed move", compare(base, lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), { ...none, moves: [{ name: "serde", from: "1.0.0", to: "1.0.1", reason: "x" }] }), false],
    ["a protected crate added", compare(base, lock([...base.packages.map((one) => [one.name, one.version, one.source, one.checksum]), ["windows", "0.63.0", reg, "dd"]]), none), true],
    ["a listed protected addition", compare(base, lock([...base.packages.map((one) => [one.name, one.version, one.source, one.checksum]), ["windows", "0.63.0", reg, "dd"]]), { ...none, additions: [{ name: "windows", to: "0.63.0", reason: "x" }] }), false],
    ["a windows-sys version added unlisted", compare(base, lock([...base.packages.map((one) => [one.name, one.version, one.source, one.checksum]), ["windows-sys", "0.48.0", reg, "ee"]]), none), true],
    ["a protected move, even listed",compare(base, lock([["serde", "1.0.0", reg, "aa"], ["windows", "0.63.0", reg, "dd"], ["flashrail", "0.4.8"]]), { ...none, moves: [{ name: "windows", from: "0.62.2", to: "0.63.0", reason: "x" }] }), true],
    ["a protected removal, unnamed", compare(base, lock([["serde", "1.0.0", reg, "aa"], ["flashrail", "0.4.8"]]), none), true],
    ["a protected removal, named", compare(base, lock([["serde", "1.0.0", reg, "aa"], ["flashrail", "0.4.8"]]), { ...none, removals: [{ name: "windows", from: "0.62.2", reason: "x" }] }), false],
    ["a protected removal named at another version", compare(base, lock([["serde", "1.0.0", reg, "aa"], ["flashrail", "0.4.8"]]), { ...none, removals: [{ name: "windows", from: "0.61.3", reason: "x" }] }), true],
    ["a checksum change", compare(base, lock([["serde", "1.0.0", reg, "zz"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), none), true],
    ["a listed rename", compare(base, lock([["serde", "1.0.0", reg, "aa"], ["windows", "0.62.2", reg, "bb"], ["flashrail-core", "0.4.8"]]), { ...none, renames: [{ name: "flashrail", from: "flashrail", to: "flashrail-core", reason: "x" }] }), false],
    ["an unlisted rename", compare(base, lock([["serde", "1.0.0", reg, "aa"], ["windows", "0.62.2", reg, "bb"], ["flashrail-core", "0.4.8"]]), none), true],
    ["a release's version bump", compare(lock([["flashrail-core", "0.4.8"]]), lock([["flashrail-core", "0.5.0"]]), none), false],
    ["a workspace crate gone", compare(lock([["flashrail-core", "0.4.8"]]), lock([]), none), true],
    ["a registry crate under a workspace name moved", compare(lock([["flashrail-core", "0.4.8", reg, "aa"]]), lock([["flashrail-core", "0.5.0", reg, "bb"]]), none), true],
    ["patch.unused", compare(base, lock(base.packages.map((one) => [one.name, one.version, one.source, one.checksum]), true), none), true],
    ["vendored from the registry", vendored(lock([["gpui-pre", "0.3.12", reg, "ee"]]), [{ name: "gpui-pre", version: "0.3.12" }]), true],
    ["vendored at another version", vendored(lock([["gpui-pre", "0.3.13"]]), [{ name: "gpui-pre", version: "0.3.12" }]), true],
    ["vendored as recorded", vendored(lock([["gpui-pre", "0.3.12"]]), [{ name: "gpui-pre", version: "0.3.12" }]), false],
    ["a registry crate turned into a path copy, unlisted", compare(base, lock([["serde", "1.0.0"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), none), true],
    ["a registry crate turned into a listed vendored copy", compare(base, lock([["serde", "1.0.0"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), { ...none, vendored: [{ name: "serde", version: "1.0.0", reason: "x" }] }), false],
    ["a listed vendored copy at another version", compare(base, lock([["serde", "1.0.0"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]), { ...none, vendored: [{ name: "serde", version: "1.0.1", reason: "x" }] }), true],
    [
      "an unlisted move in the middle of a history",
      compareChain(
        [
          { where: "a", lock: base },
          { where: "b", lock: lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]) },
          { where: "c", lock: lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]) },
        ],
        none,
      ),
      true,
    ],
    [
      "a listed move in the middle of a history",
      compareChain(
        [
          { where: "a", lock: base },
          { where: "b", lock: lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]) },
          { where: "c", lock: lock([["serde", "1.0.1", reg, "ab"], ["windows", "0.62.2", reg, "bb"], ["flashrail", "0.4.8"]]) },
        ],
        { ...none, moves: [{ name: "serde", from: "1.0.0", to: "1.0.1", reason: "x" }] },
      ),
      false,
    ],
  ];
  return cases.filter(([, problems, want]) => (want ? problems.length === 0 : problems.length !== 0)).map(([name]) => name);
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const missed = selfTests();
  if (missed.length) {
    for (const name of missed) console.error(`  lock-diff self-test "${name}" got the wrong answer`);
    process.exit(1);
  }

  const working = readFileSync(join(root, "Cargo.lock"), "utf8");
  const movesPath = join(root, "scripts", "lock-moves.json");
  const moves = JSON.parse(readFileSync(movesPath, "utf8"));
  const flat = (text) => text.replace(/\r\n/g, "\n");

  if (!/^[0-9a-f]{40}$/.test(moves.base ?? "")) {
    console.error('  lock-diff: scripts/lock-moves.json has no "base" commit (a full sha) to judge the history from');
    process.exit(1);
  }
  const start = lockAt(moves.base);
  const listed = git(["rev-list", "--reverse", `${moves.base}..HEAD`, "--", "Cargo.lock", "src-tauri/Cargo.lock"]);
  if (!start || listed.status !== 0) {
    console.error(`  lock-diff: cannot read the history from ${moves.base} (a shallow clone needs fetch-depth 0)`);
    process.exit(1);
  }
  const history = [{ ...start, where: `${moves.base.slice(0, 7)}:${start.where.split(":").pop()}` }];
  for (const rev of listed.stdout.split(/\r?\n/).filter(Boolean)) {
    const one = lockAt(rev);
    if (!one) {
      console.error(`  lock-diff: commit ${rev} changed a lock that cannot be read back`);
      process.exit(1);
    }
    history.push({ ...one, where: `${rev.slice(0, 7)}:${one.where.split(":").pop()}` });
  }
  const steps = [...history.map((one) => ({ where: one.where, text: one.text })), { where: "the working Cargo.lock", text: working }];

  // The newest committed lock that differs from the working one, for the summary
  // and for --name-removals: the change not yet committed, or else the last commit's.
  const differing = history.filter((one) => flat(one.text) !== flat(working));
  const base = differing[differing.length - 1] ?? history[history.length - 1];

  const before = parseLock(base.text);
  const after = parseLock(working);

  // `--name-removals "<reason>"`: record every (name, version) that left the
  // lock as a removal with that reason, for a commit that removes a
  // dependency and everything only it reached. Nothing that entered or moved
  // is recorded, so the check below still judges those.
  const asked = process.argv.indexOf("--name-removals");
  if (asked !== -1) {
    const reason = process.argv[asked + 1];
    if (!reason || reason.startsWith("--")) {
      console.error("  lock-diff: --name-removals needs the reason as its argument");
      process.exit(1);
    }
    const kept = new Set(after.packages.map((one) => `${one.name} ${one.version}`));
    const named = new Set((moves.removals ?? []).map((one) => `${one.name} ${one.from}`));
    const fresh = before.packages
      .filter((one) => !kept.has(`${one.name} ${one.version}`) && !named.has(`${one.name} ${one.version}`))
      .map((one) => ({ name: one.name, from: one.version, reason }));
    moves.removals = [...(moves.removals ?? []), ...fresh];
    writeFileSync(movesPath, `${JSON.stringify(moves, null, 2)}\n`);
    console.log(`lock-diff: named ${fresh.length} removal(s) in scripts/lock-moves.json`);
  }

  const problems = compareChain(
    steps.map((one) => ({ where: one.where, lock: parseLock(one.text) })),
    moves,
  );

  for (const name of ["gpui.json", "notify.json", "accesskit.json"]) {
    const record = join(root, "vendor", name);
    if (existsSync(record)) problems.push(...vendored(after, vendoredVersions(JSON.parse(readFileSync(record, "utf8")))));
  }

  const keys = (lock) => new Set(lock.packages.map((one) => `${one.name} ${one.version}`));
  const was = keys(before);
  const now = keys(after);
  const added = [...now].filter((one) => !was.has(one));
  const removed = [...was].filter((one) => !now.has(one));
  console.log(`lock-diff: ${steps.length - 1} step(s) judged from ${moves.base.slice(0, 7)}`);
  console.log(`lock-diff: ${base.where} against the working Cargo.lock: ${was.size} packages before, ${now.size} after, ${added.length} added, ${removed.length} removed`);
  for (const one of removed) console.log(`  removed ${one}`);
  for (const one of added) console.log(`  added ${one}`);

  if (problems.length) {
    for (const one of problems) console.error(`  ${one}`);
    console.error(`\n${problems.length} lock problem(s)`);
    process.exit(1);
  }
  console.log("lock diff passed");
}
