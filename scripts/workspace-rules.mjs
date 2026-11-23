/**
 * The workspace's own rules, run by `verify:source` and `verify:tree`.
 *
 * The move to a Cargo workspace left a set of mistakes that compile: a path
 * into the old `src-tauri` layout that a measuring script still reads, a
 * profile written in a member that cargo ignores with only a warning, a `-p`
 * that makes cargo resolve features differently from every other run, a
 * release job that runs before anything is ready to release.
 *
 * Each rule is a function over text, so a planted fault is as easy to hand it
 * as the real tree. `selfTests` plants the fault each rule exists for and
 * fails the run when the rule does not find it: a gate that passes in its own
 * fail state is how checks here have gone quiet before.
 *
 * `node scripts/workspace-rules.mjs --write-frozen-reads` regenerates
 * `scripts/frozen-reads.json` from the scripts as they stand.
 */
import { spawnSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, relative, resolve, sep } from "node:path";
import { pathToFileURL } from "node:url";
// `code` blanks comments and the insides of strings by scanning, so a `//` inside a string
// (a URL) does not hide the code after it.
import { code, withoutTestItems } from "./core-rules.mjs";

const root = resolve(import.meta.dirname, "..");

/** The frozen app's folder, built from two halves so this file never matches its own patterns. */
const TAURI = "src-" + "tauri";

/** The app exe's name, built the same way for the same reason. */
const APP = "flashrail-" + "app";

const THIS = "scripts/workspace-rules.mjs";
const RELEASE_YML = ".github/workflows/release.yml";
const RELEASE_MJS = "scripts/release.mjs";
export const FROZEN_READS = "scripts/frozen-reads.json";

const lineOf = (text, at) => text.slice(0, at).split("\n").length;
const problem = (file, line, what) => ({ file, line, what });
const slash = (path) => path.split(sep).join("/");
const readText = (path) => readFileSync(join(root, path), "utf8");

function git(args) {
  return spawnSync("git", args, { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

/** Tracked files under some paths, forward slashes, or null when git does not answer. */
function tracked(paths) {
  const listed = git(["ls-files", "-z", "--", ...paths]);
  if (listed.status !== 0) return null;
  return listed.stdout.split("\0").filter(Boolean);
}

/** Every file under a folder on disk, skipping build output and worktrees. */
function walk(dir, out = []) {
  const full = join(root, dir);
  if (!existsSync(full)) return out;
  for (const name of readdirSync(full)) {
    if (name === "target" || name === ".claude" || name === "node_modules") continue;
    const path = `${dir}/${name}`;
    if (statSync(join(root, path)).isDirectory()) walk(path, out);
    else out.push(path);
  }
  return out;
}

/** The lines of one `[table]` of a TOML file, up to the next header, or null when it is absent. */
export function table(text, header) {
  const lines = text.split(/\r?\n/);
  const start = lines.findIndex((line) => line.trim() === `[${header}]`);
  if (start === -1) return null;
  const body = [];
  for (let at = start + 1; at < lines.length; at += 1) {
    if (/^\s*\[/.test(lines[at])) break;
    body.push({ line: at + 1, text: lines[at] });
  }
  return body;
}

/** A walk that read fewer files than it is committed to is reading the wrong place. */
export function minimums(counts, wanted) {
  const found = [];
  for (const [dir, least] of Object.entries(wanted)) {
    const got = counts[dir] ?? 0;
    if (got < least) {
      found.push(
        problem(dir, null, `the walk read ${got} files here, fewer than its committed ${least}, so it is checking nothing`),
      );
    }
  }
  return found;
}

/*
 * Nothing points at the layout before the workspace.
 *
 * A measuring script that still reads `src-tauri\target\release\sill.exe`
 * measures a stale exe, or none, and says nothing about it.
 */
const OLD_LAYOUT = [
  `${TAURI}/target`,
  `${TAURI}\\target`,
  `${TAURI}\\\\target`,
  `${TAURI}/Cargo.toml`,
  `${TAURI}\\Cargo.toml`,
  `${TAURI}\\\\Cargo.toml`,
  `${TAURI}/Cargo.lock`,
  `${TAURI}\\Cargo.lock`,
  `${TAURI}\\\\Cargo.lock`,
  `workspaces: ${TAURI}`,
];
const OLD_LAYOUT_SPLIT = new RegExp(
  `["'\`]${TAURI}["'\`].*["'\`]Cargo\\.(?:toml|lock)["'\`]|["'\`]Cargo\\.(?:toml|lock)["'\`].*["'\`]${TAURI}["'\`]`,
);
export const OLD_LAYOUT_ROOTS = ["package.json", "scripts", ".github", "docs/budgets.md", "docs/benchmark.md"];
export const OLD_LAYOUT_MIN_FILES = 35;
/** Files that name the old layout on purpose, each with its reason. */
const OLD_LAYOUT_EXEMPT = {
  [THIS]: "holds the patterns",
  "scripts/lock-diff.mjs": "reads the lock as it was before the workspace, out of git history",
  [FROZEN_READS]: "is the list of frozen paths the scripts name",
};

export function oldLayout(files) {
  const found = [];
  for (const { path, text } of files) {
    if (OLD_LAYOUT_EXEMPT[path]) continue;
    text.split(/\r?\n/).forEach((line, at) => {
      const hit = OLD_LAYOUT.find((one) => line.includes(one));
      if (hit) {
        found.push(
          problem(path, at + 1, `names \`${hit}\`, the layout before the workspace; the root Cargo.toml, Cargo.lock and target replace it`),
        );
      } else if (OLD_LAYOUT_SPLIT.test(line)) {
        found.push(
          problem(path, at + 1, `joins "${TAURI}" with Cargo.toml or Cargo.lock in one statement, the layout before the workspace`),
        );
      }
    });
  }
  return found;
}

/*
 * The manifests say what the workspace means.
 *
 * Cargo ignores a member's `[profile]` and falls back to resolver 1 with
 * nothing but a warning, and a member feature that enables a dependency makes
 * `cargo test --workspace` and a narrower run build different graphs.
 */
export const MEMBERS = ["crates/flashrail-core", "crates/flashrail-index", "crates/flashrail-match", "crates/flashrail-native", "crates/flashrail-supervisor"];

export function manifests({ rootToml, members, cargoConfig }) {
  const found = [];

  const workspace = table(rootToml, "workspace");
  if (!workspace) {
    found.push(problem("Cargo.toml", null, "has no [workspace] table"));
  } else {
    if (!workspace.some((one) => /^\s*resolver\s*=\s*"3"\s*$/.test(one.text))) {
      found.push(problem("Cargo.toml", null, 'does not set resolver = "3"; cargo falls back to resolver 1 with only a warning'));
    }
    const listed = workspace
      .map((one) => one.text)
      .join("\n")
      .match(/^\s*members\s*=\s*\[([^\]]*)\]/m);
    const named = listed ? [...listed[1].matchAll(/"([^"]+)"/g)].map((one) => one[1]).sort() : [];
    if (named.join(",") !== [...MEMBERS].sort().join(",")) {
      found.push(
        problem("Cargo.toml", null, `lists members [${named.join(", ")}], and ${THIS} checks [${MEMBERS.join(", ")}]; change both together`),
      );
    }
  }

  const shared = table(rootToml, "workspace.package");
  if (!shared || !shared.some((one) => /^\s*version\s*=\s*"[^"]+"\s*$/.test(one.text))) {
    found.push(problem("Cargo.toml", null, "has no [workspace.package] version, the one version every crate takes"));
  }

  for (const { path, text } of members) {
    const head = table(text, "package") ?? [];
    if (!head.some((one) => /^\s*version\.workspace\s*=\s*true\s*$/.test(one.text))) {
      found.push(problem(path, null, "does not take version.workspace = true, so CARGO_PKG_VERSION could read another number"));
    }
    for (const one of head) {
      if (/^\s*version\s*=/.test(one.text)) {
        found.push(problem(path, one.line, "sets a version of its own; the workspace's is the one version"));
      }
    }

    text.split(/\r?\n/).forEach((line, at) => {
      if (/^\s*\[profile/.test(line)) {
        found.push(
          problem(path, at + 1, "has a [profile] table, which cargo ignores in a member with only a warning; profiles live in the root Cargo.toml"),
        );
      }
      if (/\boptional\s*=\s*true\b/.test(line)) {
        found.push(
          problem(path, at + 1, "has an optional dependency, which is a feature that enables a dependency; every run builds one feature set"),
        );
      }
    });

    const features = (table(text, "features") ?? []).map((one) => one.text).join("\n");
    const entries = [...features.matchAll(/^\s*([A-Za-z0-9_-]+)\s*=\s*\[([^\]]*)\]/gm)];
    const names = new Set(entries.map((one) => one[1]));
    for (const entry of entries) {
      for (const item of entry[2].matchAll(/"([^"]*)"/g)) {
        const value = item[1];
        if (value.includes("dep:") || value.includes("/") || !names.has(value)) {
          found.push(
            problem(path, null, `feature \`${entry[1]}\` enables \`${value}\`, a dependency or a dependency's feature; a member feature names only its own features`),
          );
        }
      }
    }
  }

  const everyManifest = [{ path: "Cargo.toml", text: rootToml }, ...members];
  if (cargoConfig !== null) everyManifest.push({ path: ".cargo/config.toml", text: cargoConfig });
  for (const { path, text } of everyManifest) {
    text.split(/\r?\n/).forEach((line, at) => {
      if (/^\s*panic\s*=\s*["']abort["']/.test(line)) {
        found.push(problem(path, at + 1, 'sets panic = "abort"; ui::guard and main\'s guard need unwinding'));
      }
    });
  }

  const core = members.find((one) => one.path === "crates/flashrail-core/Cargo.toml");
  for (const one of core ? table(core.text, "lib") ?? [] : []) {
    if (/^\s*crate-type\s*=/.test(one.text)) {
      found.push(problem(core.path, one.line, "gives flashrail-core a crate-type; the brain is a plain rlib"));
    }
  }

  return found;
}

/** Cargo's own warnings that a manifest is being read differently from how it is written. */
export const CARGO_WARNINGS = [
  [/profiles for the non root package will be ignored/, "a member's [profile] is being ignored"],
  [/defaulting to `resolver = "1"`/, "the workspace fell back to resolver 1"],
];

export function cargoWarnings(stderr) {
  return CARGO_WARNINGS.filter(([pattern]) => pattern.test(stderr)).map(([, what]) =>
    problem("Cargo.toml", null, `cargo warns that ${what}`),
  );
}

function metadata(cwd, extra) {
  return spawnSync("cargo", ["metadata", "--format-version", "1", "--no-deps", ...extra], {
    cwd,
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
}

/** No two workspace binaries share a name, and none is called `sill`, v0.4.8's program. */
export function binaries(meta) {
  const found = [];
  const seen = new Map();
  for (const pkg of meta.packages) {
    if (!meta.workspace_members.includes(pkg.id)) continue;
    const where = slash(relative(root, pkg.manifest_path));
    for (const target of pkg.targets) {
      if (!target.kind.includes("bin")) continue;
      if (target.name === "sill") {
        found.push(problem(where, null, "builds a binary named sill, v0.4.8's name; Flashrail's programs are flashrail and flashrail-app"));
      }
      if (seen.has(target.name)) {
        found.push(
          problem(where, null, `two workspace binaries are named ${target.name} (${seen.get(target.name)} and ${pkg.name}); one overwrites the other in target`),
        );
      } else {
        seen.set(target.name, pkg.name);
      }
    }
  }
  return found;
}

/*
 * No release before the native app ships.
 *
 * GitHub runs jobs without `needs` in parallel, so a guard only holds the jobs
 * that wait for it, and `release.mjs` tags and pushes before CI ever runs.
 */
export const GUARD_NAME = "No release until the native app ships";
const REFUSAL = /console\.error\(\s*"no release until the native app ships[^"]*"\s*\);\s*\r?\nprocess\.exit\(1\);/;

export function releaseGuard(yml, mjs) {
  const found = [];
  const lines = yml.split(/\r?\n/);
  const jobsAt = lines.findIndex((line) => /^jobs:\s*$/.test(line));

  if (jobsAt === -1) {
    found.push(problem(RELEASE_YML, null, "has no jobs: table for the guard to stand in"));
  } else {
    const jobs = [];
    for (let at = jobsAt + 1; at < lines.length; at += 1) {
      if (/^\S/.test(lines[at])) break;
      const name = lines[at].match(/^  ([A-Za-z0-9_-]+):\s*$/);
      if (name) jobs.push({ name: name[1], start: at });
    }
    jobs.forEach((job, k) => {
      const end = k + 1 < jobs.length ? jobs[k + 1].start : lines.length;
      job.body = lines.slice(job.start + 1, end);
    });

    const release = jobs.find((job) => job.name === "release");
    if (!release) {
      found.push(problem(RELEASE_YML, null, "has no release job for the guard to stand in"));
    } else {
      const stepsAt = release.body.findIndex((line) => /^    steps:\s*$/.test(line));
      const first = stepsAt === -1 ? -1 : release.body.findIndex((line, at) => at > stepsAt && /^      - /.test(line));
      const item = [];
      if (first !== -1) {
        item.push(release.body[first]);
        for (let at = first + 1; at < release.body.length; at += 1) {
          if (/^      - /.test(release.body[at]) || /^    \S/.test(release.body[at])) break;
          item.push(release.body[at]);
        }
      }
      const step = item.join("\n");
      if (!step.includes(`name: ${GUARD_NAME}`) || !/\bexit 1\b/.test(step)) {
        found.push(problem(RELEASE_YML, release.start + 1, `the release job's first step is not the "${GUARD_NAME}" step that exits 1`));
      }
    }

    for (const job of jobs) {
      if (job.name === "release") continue;
      const at = job.body.findIndex((line) => /^    needs:/.test(line));
      let needs = at === -1 ? "" : job.body[at].replace(/^    needs:/, "");
      for (let next = at + 1; at !== -1 && next < job.body.length && /^      - /.test(job.body[next]); next += 1) {
        needs += ` ${job.body[next]}`;
      }
      if (!/\brelease\b/.test(needs)) {
        found.push(problem(RELEASE_YML, job.start + 1, `job ${job.name} does not need release, so it runs beside the guard instead of after it`));
      }
    }
  }

  const refusal = mjs.search(REFUSAL);
  const firstRun = mjs.search(/\b(?:execFileSync|spawnSync|execSync|spawn)\(/);
  if (refusal === -1 || (firstRun !== -1 && firstRun < refusal)) {
    found.push(problem(RELEASE_MJS, null, 'does not refuse with "no release until the native app ships" and exit 1 before it runs anything'));
  }

  return found;
}

/*
 * No `-p` or `--package` on a cargo command line.
 *
 * A `-p` run resolves features for that package alone, so it builds a graph
 * no other command builds. `node -p` is not a cargo line and passes.
 */
export function packageFlag(files) {
  const found = [];
  for (const { path, text } of files) {
    const commands = [];
    if (path.endsWith(".json")) {
      for (const [name, value] of Object.entries(JSON.parse(text).scripts ?? {})) {
        commands.push({ line: lineOf(text, Math.max(0, text.indexOf(`"${name}"`))), text: value });
      }
    } else {
      const lines = text.split(/\r?\n/);
      for (let at = 0; at < lines.length; at += 1) {
        const start = at;
        let line = lines[at];
        while (/\\\s*$/.test(line) && at + 1 < lines.length) {
          at += 1;
          line = line.replace(/\\\s*$/, " ") + lines[at];
        }
        commands.push({ line: start + 1, text: line });
      }
    }
    for (const command of commands) {
      for (const segment of command.text.split(/&&|\|\||;|\|/)) {
        const cargo = segment.match(/\bcargo\s+(.*)$/);
        if (cargo && /(^|\s)(-p|--package)(\s|=|$)/.test(cargo[1])) {
          found.push(problem(path, command.line, `\`${segment.trim()}\` narrows cargo to one package, which resolves features differently from every other run`));
        }
      }
    }
  }
  return found;
}

/*
 * Exits and the own-program rule over the native crates.
 *
 * Every exit is `self_exit`, after the log is closed, so no DLL detach can
 * hang it; and only the supervisor knows where Flashrail's program is, so nothing
 * else can name the app exe in an autostart entry or a task.
 */
export const NATIVE_MIN_FILES = {
  "crates/flashrail-core/src": 1,
  "crates/flashrail-native/src": 1,
  "crates/flashrail-supervisor/src": 1,
};
/** Test-only source that lives under `src/`. */
const TEST_ONLY = new Set([
  "crates/flashrail-supervisor/src/bin/flashrail-fake-app.rs",
  // Under `src/` and compiled only for tests: `lib.rs` declares `#[cfg(test)] mod suite;`.
  "crates/flashrail-core/src/suite/real_tasks.rs",
  // The same, and it runs the test binary again as the out-of-process UI Automation provider.
  "crates/flashrail-core/src/suite/uia_provider.rs",
]);
/**
 * Sites still to be converted, each `{ file, rule, until }` with `rule` "exit"
 * or "current_exe". Empty: the brain moved in with none.
 */
export const NATIVE_PENDING = [];


export function nativeSource(files) {
  const found = [];
  const pending = (file, rule) => NATIVE_PENDING.some((one) => one.file === file && one.rule === rule);

  for (const { path, text } of files) {
    const isTest = /^crates\/[^/]+\/tests\//.test(path) || TEST_ONLY.has(path);

    if (path.endsWith(".rs") && /^crates\/[^/]+\/src\//.test(path) && !isTest) {
      const body = code(withoutTestItems(text));
      for (const hit of body.matchAll(/\bstd::process::exit\b|\bprocess::exit\s*\(|\bExitProcess\b/g)) {
        if (pending(path, "exit")) continue;
        found.push(
          problem(path, lineOf(text, hit.index), `\`${hit[0]}\` exits without closing the log and can hang in a DLL detach; use flashrail_supervisor::self_exit`),
        );
      }
      if (!path.startsWith("crates/flashrail-supervisor/src/")) {
        for (const hit of body.matchAll(/\bcurrent_exe\s*\(/g)) {
          if (pending(path, "current_exe")) continue;
          found.push(
            problem(path, lineOf(text, hit.index), "asks for its own exe; outside the supervisor Flashrail's program is flashrail_supervisor::program()"),
          );
        }
      }
    }

    if (!isTest && !path.startsWith("crates/flashrail-supervisor/") && path !== "crates/flashrail-native/Cargo.toml") {
      const at = text.indexOf(APP);
      if (at !== -1) {
        found.push(
          problem(path, lineOf(text, at), `names ${APP}; only the supervisor names the app exe, through app_program(), and flashrail-native's Cargo.toml declares it`),
        );
      }
    }
  }
  return found;
}

/*
 * Every path a script names inside the frozen trees is listed.
 *
 * `src-tauri` and `src` are frozen at v0.4.8, and what they hold moves out of
 * them. A script reading a moved file reads nothing, and the rules that guard
 * a missing file with `existsSync` would switch off without a word, so the
 * list is where an audit of each move starts.
 */
export function frozenMentions(files) {
  const out = new Map();
  const add = (file, path) => out.set(`${file}\0${path}`, { file, path });
  for (const { path, text } of files) {
    // A path inside `src-tauri`, or inside `src` by its own top-level entries, so a
    // vendored crate's `src/platform.rs` is not mistaken for the frozen Svelte tree.
    // A bare folder name counts only where it is joined or walked, below.
    for (const hit of text.matchAll(/["'`]((?:src-tauri\/[^"'`$\s]*)|(?:src\/(?:lib|routes|app\.html)(?:\/[^"'`$\s]*)?))["'`]/g)) {
      add(path, hit[1]);
    }
    for (const hit of text.matchAll(/sources\(\s*["']((?:src|src-tauri)(?:\/[^"']*)?)["']\s*\)/g)) add(path, hit[1]);
    for (const hit of text.matchAll(/join\(\s*(?:root|ROOT)\s*,\s*((?:["'][^"']*["']\s*,?\s*)+)\)/g)) {
      const parts = [...hit[1].matchAll(/["']([^"']*)["']/g)].map((one) => one[1]);
      if (parts[0] === "src" || parts[0] === TAURI) add(path, parts.join("/"));
    }
  }
  return [...out.values()].sort((a, b) => `${a.file}\0${a.path}`.localeCompare(`${b.file}\0${b.path}`));
}

export function frozenReads(files, record) {
  const found = [];
  const now = frozenMentions(files);
  const key = (one) => `${one.file}\0${one.path}`;
  const listed = new Set((record.reads ?? []).map(key));
  const seen = new Set(now.map(key));
  for (const one of now) {
    if (!listed.has(key(one))) {
      found.push(
        problem(one.file, null, `names ${one.path}, inside the frozen v0.4.8 tree, and ${FROZEN_READS} does not list it; run \`node ${THIS} --write-frozen-reads\` and commit the list`),
      );
    }
  }
  for (const one of record.reads ?? []) {
    if (!seen.has(key(one))) {
      found.push(problem(FROZEN_READS, null, `lists ${one.file} naming ${one.path}, which it no longer does; regenerate the list`));
    }
  }
  return found;
}

/** The scripts the frozen-path list covers. */
function frozenFiles() {
  return (tracked(["scripts"]) ?? [])
    .filter((path) => path.endsWith(".mjs") && path !== THIS && existsSync(join(root, path)))
    .map((path) => ({ path, text: readText(path) }));
}
export const FROZEN_MIN_FILES = 20;

/*
 * What git must track and ignore.
 *
 * `node.exe` is 93 MB and would sit in the public history for good; the
 * build-slot config is what makes the disk check exist on a fresh clone.
 */
export function trackedState() {
  const node = tracked(["resources/node"]);
  const ignored = (path) => git(["check-ignore", "-q", "--no-index", "--", path]).status === 0;
  return {
    gitOk: node !== null,
    node: node ?? [],
    configTracked: git(["ls-files", "--error-unmatch", "--", ".claude/build-slot.json"]).status === 0,
    localIgnored: ignored(".claude/settings.local.json"),
    nestedIgnored: ignored("crates/flashrail-core/.claude/settings.local.json"),
  };
}

export function trackedProblems(state) {
  if (!state.gitOk) return [problem(".", null, "git did not answer, so what is tracked could not be checked")];
  const found = [];
  for (const path of state.node) {
    found.push(problem(path, null, "is tracked; resources/node/ is fetched per machine, and node.exe alone is 93 MB of public history"));
  }
  if (!state.configTracked) {
    found.push(problem(".claude/build-slot.json", null, "is not tracked, so build-slot's disk check does nothing on a fresh clone"));
  }
  if (!state.localIgnored) {
    found.push(problem(".claude/settings.local.json", null, "is not ignored; the .gitignore exception names build-slot.json alone"));
  }
  if (!state.nestedIgnored) {
    found.push(problem(".gitignore", null, "no longer ignores a nested .claude folder such as crates/flashrail-core/.claude/"));
  }
  return found;
}

/** Every rule over the real tree, and how many files each walk read. */
export function workspaceProblems() {
  const found = [];
  const counts = {};

  const layout = (tracked(OLD_LAYOUT_ROOTS) ?? []).filter((path) => existsSync(join(root, path)));
  counts["old-layout files"] = layout.length;
  found.push(...minimums({ "old-layout files": layout.length }, { "old-layout files": OLD_LAYOUT_MIN_FILES }));
  found.push(...oldLayout(layout.map((path) => ({ path, text: readText(path) }))));

  const memberPaths = MEMBERS.map((member) => `${member}/Cargo.toml`);
  for (const path of memberPaths) {
    if (!existsSync(join(root, path))) found.push(problem(path, null, "is missing, and every cargo command fails on a member that does not exist"));
  }
  found.push(
    ...manifests({
      rootToml: readText("Cargo.toml"),
      members: memberPaths.filter((path) => existsSync(join(root, path))).map((path) => ({ path, text: readText(path) })),
      cargoConfig: existsSync(join(root, ".cargo/config.toml")) ? readText(".cargo/config.toml") : null,
    }),
  );

  const meta = metadata(root, ["--locked"]);
  if (meta.status !== 0) {
    found.push(problem("Cargo.toml", null, `cargo metadata --no-deps --locked failed: ${(meta.stderr ?? String(meta.error)).trim().split("\n").slice(-3).join(" ")}`));
  } else {
    found.push(...cargoWarnings(meta.stderr));
    found.push(...binaries(JSON.parse(meta.stdout)));
  }

  found.push(...releaseGuard(readText(RELEASE_YML), readText(RELEASE_MJS)));

  const workflows = (tracked([".github/workflows"]) ?? []).filter((path) => path.endsWith(".yml"));
  found.push(...packageFlag(["package.json", ...workflows].map((path) => ({ path, text: readText(path) }))));

  const crates = MEMBERS.flatMap((member) => walk(member));
  for (const dir of Object.keys(NATIVE_MIN_FILES)) {
    counts[dir] = crates.filter((path) => path.startsWith(`${dir}/`) && path.endsWith(".rs")).length;
  }
  found.push(...minimums(counts, NATIVE_MIN_FILES));
  found.push(...nativeSource(crates.map((path) => ({ path, text: readText(path) }))));

  const scripts = frozenFiles();
  counts["frozen-path scripts"] = scripts.length;
  found.push(...minimums({ "frozen-path scripts": scripts.length }, { "frozen-path scripts": FROZEN_MIN_FILES }));
  found.push(...frozenReads(scripts, JSON.parse(readText(FROZEN_READS))));

  return { problems: found, counts };
}

/** The tracked-file rules over the real tree, for `verify:tree`. */
export function treeProblems() {
  return trackedProblems(trackedState());
}

/*
 * Each rule handed the fault it exists for.
 *
 * `want: true` means the rule must report at least one problem; `false` means
 * it must report none, so a rule that flags everything is caught too.
 */
export function selfTests() {
  const failed = [];
  let ran = 0;
  const expect = (name, problems, want) => {
    ran += 1;
    if (want && problems.length === 0) {
      failed.push(problem(THIS, null, `self-test "${name}" planted its fault and the rule found nothing`));
    } else if (!want && problems.length !== 0) {
      failed.push(problem(THIS, null, `self-test "${name}" is clean and the rule reported: ${problems.map((one) => one.what).join("; ")}`));
    }
  };

  // The old layout: one plant per pattern, the split form, and a clean line.
  for (const pattern of OLD_LAYOUT) {
    expect(`old layout: ${pattern}`, oldLayout([{ path: "scripts/x.ps1", text: `$Exe = '${pattern}'` }]), true);
  }
  expect(
    "old layout: split statement",
    oldLayout([{ path: "scripts/x.mjs", text: `const MANIFEST = ["--manifest-path", join("${TAURI}", "Cargo.toml")];` }]),
    true,
  );
  expect("old layout: clean", oldLayout([{ path: "scripts/x.ps1", text: "$Exe = 'target/release/flashrail.exe'" }]), false);

  // The manifest rules over planted manifests.
  const cleanRoot = `[workspace]\nresolver = "3"\nmembers = [${MEMBERS.map((one) => `"${one}"`).join(", ")}]\n\n[workspace.package]\nversion = "1.0.0"\n`;
  const member = (name, extra = "") => ({
    path: `crates/${name}/Cargo.toml`,
    text: `[package]\nname = "${name}"\nversion.workspace = true\nedition = "2021"\n\n[lib]\ndoctest = false\n${extra}`,
  });
  const clean = () => [member("flashrail-core"), member("flashrail-native"), member("flashrail-supervisor")];
  const plant = (extra, name = "flashrail-native") => clean().map((one) => (one.path === `crates/${name}/Cargo.toml` ? member(name, extra) : one));
  expect("manifests: clean", manifests({ rootToml: cleanRoot, members: clean(), cargoConfig: null }), false);
  expect("manifests: no resolver", manifests({ rootToml: cleanRoot.replace('resolver = "3"\n', ""), members: clean(), cargoConfig: null }), true);
  expect("manifests: member profile", manifests({ rootToml: cleanRoot, members: plant("\n[profile.dev]\nincremental = false\n"), cargoConfig: null }), true);
  expect(
    "manifests: member version",
    manifests({ rootToml: cleanRoot, members: [{ path: "crates/flashrail-native/Cargo.toml", text: '[package]\nname = "flashrail-native"\nversion = "0.1.0"\n' }, member("flashrail-core"), member("flashrail-supervisor")], cargoConfig: null }),
    true,
  );
  expect("manifests: feature names dep:", manifests({ rootToml: cleanRoot, members: plant('\n[features]\nx = ["dep:serde"]\n'), cargoConfig: null }), true);
  expect("manifests: feature names a dependency feature", manifests({ rootToml: cleanRoot, members: plant('\n[features]\nx = ["serde/std"]\n'), cargoConfig: null }), true);
  expect("manifests: feature names a dependency", manifests({ rootToml: cleanRoot, members: plant('\n[features]\nx = ["serde"]\n'), cargoConfig: null }), true);
  expect("manifests: feature names a feature", manifests({ rootToml: cleanRoot, members: plant('\n[features]\nx = []\ny = ["x"]\n'), cargoConfig: null }), false);
  expect("manifests: optional dependency", manifests({ rootToml: cleanRoot, members: plant('\n[dependencies]\nserde = { version = "1", optional = true }\n'), cargoConfig: null }), true);
  expect("manifests: panic abort", manifests({ rootToml: `${cleanRoot}\n[profile.release]\npanic = "abort"\n`, members: clean(), cargoConfig: null }), true);
  expect("manifests: flashrail-core crate-type", manifests({ rootToml: cleanRoot, members: plant('crate-type = ["rlib"]\n', "flashrail-core"), cargoConfig: null }), true);

  // Cargo's own warnings, read from a real cargo run on a planted workspace.
  const scratch = mkdtempSync(join(tmpdir(), "flashrail-rules-"));
  try {
    mkdirSync(join(scratch, "a", "src"), { recursive: true });
    writeFileSync(join(scratch, "Cargo.toml"), '[workspace]\nmembers = ["a"]\n');
    writeFileSync(join(scratch, "a", "Cargo.toml"), '[package]\nname = "a"\nversion = "0.1.0"\nedition = "2021"\n\n[profile.dev]\nincremental = false\n');
    writeFileSync(join(scratch, "a", "src", "lib.rs"), "\n");
    const planted = metadata(scratch, ["--offline"]);
    ran += 1;
    if (planted.status !== 0 || cargoWarnings(planted.stderr).length !== CARGO_WARNINGS.length) {
      failed.push(problem(THIS, null, `self-test "cargo warnings" planted a member profile and no resolver, and the rule found ${planted.status === 0 ? cargoWarnings(planted.stderr).length : "no cargo run"} of ${CARGO_WARNINGS.length}: ${(planted.stderr ?? "").trim().split("\n")[0]}`));
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }

  // The binary names over planted metadata.
  const pkg = (name, bins) => ({ id: name, name, manifest_path: join(root, "crates", name, "Cargo.toml"), targets: bins.map((one) => ({ name: one, kind: ["bin"] })) });
  const meta = (packages) => ({ packages, workspace_members: packages.map((one) => one.id) });
  expect("binaries: clean", binaries(meta([pkg("flashrail-supervisor", ["flashrail", "flashrail-fake-app"]), pkg("flashrail-native", [APP])])), false);
  expect("binaries: two of one name", binaries(meta([pkg("flashrail-supervisor", ["flashrail"]), pkg("flashrail-native", ["flashrail"])])), true);
  expect("binaries: one named sill", binaries(meta([pkg("flashrail-supervisor", ["sill"])])), true);

  // The release guard over a planted workflow and release script.
  const guard = `      - name: ${GUARD_NAME}\n        shell: bash\n        run: exit 1\n`;
  const yml = (first, extraJob) => `jobs:\n  release:\n    runs-on: windows-latest\n    steps:\n${first}      - uses: actions/checkout@v4\n${extraJob}`;
  const mjs = 'import { execFileSync } from "node:child_process";\n\nconsole.error("no release until the native app ships: x");\nprocess.exit(1);\n\nexecFileSync("git", []);\n';
  expect("release guard: clean", releaseGuard(yml(guard, "  later:\n    needs: release\n    runs-on: x\n"), mjs), false);
  expect("release guard: guard not first", releaseGuard(`jobs:\n  release:\n    steps:\n      - uses: actions/checkout@v4\n${guard}`, mjs), true);
  expect("release guard: a job that does not wait", releaseGuard(yml(guard, "  later:\n    runs-on: x\n"), mjs), true);
  expect("release guard: script refuses too late", releaseGuard(yml(guard, ""), 'execFileSync("git", []);\nconsole.error("no release until the native app ships: x");\nprocess.exit(1);\n'), true);

  // The -p rule.
  expect("-p: package.json", packageFlag([{ path: "package.json", text: '{"scripts":{"a":"cargo test -p flashrail-core"}}' }]), true);
  expect("-p: --package=", packageFlag([{ path: "package.json", text: '{"scripts":{"a":"node x && cargo check --package=flashrail-core"}}' }]), true);
  expect("-p: workflow", packageFlag([{ path: ".github/workflows/x.yml", text: "        run: cargo test -p flashrail-core --lib" }]), true);
  expect("-p: node -p passes", packageFlag([{ path: ".github/workflows/x.yml", text: "          version=$(node -p \"require('./package.json').version\")" }]), false);

  // Exits and the own-program rule over planted source.
  const rs = (path, text) => nativeSource([{ path, text }]);
  expect("exits: std::process::exit", rs("crates/flashrail-native/src/lib.rs", "fn f() { std::process::exit(1) }"), true);
  expect("exits: ExitProcess", rs("crates/flashrail-supervisor/src/main.rs", "unsafe { ExitProcess(0) }"), true);
  expect("exits: after a // inside a string", rs("crates/flashrail-native/src/lib.rs", 'fn f() { let u = "https://x"; std::process::exit(1) }'), true);
  expect("exits: a comment is prose",rs("crates/flashrail-native/src/lib.rs", "// not std::process::exit, see self_exit\nfn f() {}"), false);
  expect("exits: unit tests may", rs("crates/flashrail-native/src/lib.rs", "fn f() {}\n#[cfg(test)]\nmod tests { fn t() { std::process::exit(0) } }"), false);
  expect("exits: after an early #[cfg(test)] mod;", rs("crates/flashrail-core/src/lib.rs", "pub mod a;\n#[cfg(test)]\nmod suite;\npub fn quit() { std::process::exit(1) }"), true);
  expect("exits: after a test module", rs("crates/flashrail-core/src/lib.rs", "#[cfg(test)]\nmod tests { fn t() {} }\npub fn quit() { std::process::exit(1) }"), true);
  expect("exits: after a test module with a brace in a string", rs("crates/flashrail-core/src/lib.rs", '#[cfg(test)]\nmod tests { fn t() { let s = "{"; } }\npub fn quit() { std::process::exit(1) }'), true);
  expect("own program: current_exe outside the supervisor", rs("crates/flashrail-native/src/main.rs", "let me = std::env::current_exe();"), true);
  expect("own program: current_exe in the supervisor", rs("crates/flashrail-supervisor/src/lib.rs", "let me = std::env::current_exe();"), false);
  expect(`own program: ${APP} in flashrail-native's source`, rs("crates/flashrail-native/src/main.rs", `// starts ${APP}.exe`), true);
  expect(`own program: ${APP} in flashrail-native's manifest`, rs("crates/flashrail-native/Cargo.toml", `[[bin]]\nname = "${APP}"`), false);
  expect(`own program: ${APP} in a test`, rs("crates/flashrail-native/tests/real_window/main.rs", `env!("CARGO_BIN_EXE_${APP}")`), false);

  // The walk minimum.
  expect("walk minimum", minimums({ "crates/x/src": 0 }, { "crates/x/src": 1 }), true);

  // The frozen-reads list, both directions.
  const script = { path: "scripts/x.mjs", text: 'const LIB = "src/lib/x.ts";\nconst t = readFileSync(join(root, "src-tauri", "src", "y.rs"));\n' };
  const listed = { reads: [{ file: "scripts/x.mjs", path: "src-tauri/src/y.rs" }, { file: "scripts/x.mjs", path: "src/lib/x.ts" }] };
  expect("frozen reads: listed", frozenReads([script], listed), false);
  expect("frozen reads: unlisted", frozenReads([script], { reads: listed.reads.slice(1) }), true);
  expect("frozen reads: stale", frozenReads([script], { reads: [...listed.reads, { file: "scripts/x.mjs", path: "src/gone.ts" }] }), true);

  // What git tracks and ignores, over planted states.
  const state = { gitOk: true, node: [], configTracked: true, localIgnored: true, nestedIgnored: true };
  expect("tracked: clean", trackedProblems(state), false);
  expect("tracked: node.exe staged", trackedProblems({ ...state, node: ["resources/node/node.exe"] }), true);
  expect("tracked: config untracked", trackedProblems({ ...state, configTracked: false }), true);
  expect("tracked: settings.local.json not ignored", trackedProblems({ ...state, localIgnored: false }), true);
  expect("tracked: nested .claude not ignored", trackedProblems({ ...state, nestedIgnored: false }), true);

  return { problems: failed, ran };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  if (process.argv.includes("--write-frozen-reads")) {
    const path = join(root, FROZEN_READS);
    const record = existsSync(path) ? JSON.parse(readFileSync(path, "utf8")) : {};
    // `crateReads` is the Rust crates' own list, which verify-source.mjs checks; it is kept as it is.
    const next = { note: record.note ?? "", reads: frozenMentions(frozenFiles()), retired: record.retired ?? [], crateReads: record.crateReads ?? [] };
    writeFileSync(path, `${JSON.stringify(next, null, 2)}\n`);
    console.log(`${FROZEN_READS}: ${next.reads.length} paths into the frozen trees`);
  } else {
    console.log("usage: node scripts/workspace-rules.mjs --write-frozen-reads");
    process.exit(2);
  }
}
