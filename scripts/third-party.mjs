/**
 * The third-party notices the native build ships with.
 *
 * Writes two files from what `Cargo.lock` resolves for Windows, starting at the crates that make
 * the shipped executables (`sill-native`, which is the app, and `sill-supervisor`) and following
 * normal dependencies only (build and dev dependencies do not ship):
 *
 * - `resources/THIRD-PARTY.txt`: every crate, its version, its licence as it declares it, where it
 *   comes from, and the licence text of anything a crate embeds under another licence;
 * - `resources/LICENSE-APACHE-2.0.txt`: the Apache License 2.0, copied from the vendored
 *   `gpui-pre`, because Apache-2.0 section 4 has the licence travel with the work.
 *
 * It fails on a licence outside `ALLOWED`, on a crate with no licence field, on a crate known to
 * embed assets under another licence (`EMBEDS`) whose notice `resources/NOTICE` does not carry,
 * and on a `NOTICE` that lacks one of `NOTICES`. Sill's own crates are AGPL-3.0-only and listed in
 * no file here.
 *
 *   node scripts/third-party.mjs          write both files
 *   node scripts/third-party.mjs --check  fail if either file differs from what would be written
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const OUT = join(root, "resources", "THIRD-PARTY.txt");
const APACHE_OUT = join(root, "resources", "LICENSE-APACHE-2.0.txt");
const APACHE_FROM = join(root, "vendor", "gpui-pre", "LICENSE-APACHE");
const NOTICE = join(root, "resources", "NOTICE");
const ROOTS = ["sill-native", "sill-supervisor"];

/** SPDX identifiers a shipped crate may be under (any one side of an OR, every side of an AND). */
const ALLOWED = new Set([
  "0BSD",
  "Apache-2.0",
  "Apache-2.0 WITH LLVM-exception",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "BSL-1.0",
  "CC0-1.0",
  "ISC",
  "MIT",
  "MIT-0",
  "MPL-2.0",
  "Unicode-3.0",
  "Unlicense",
  "Zlib",
]);

/** Crates that carry assets under a licence other than their own: the notice NOTICE must name, and the file whose text ships. */
const EMBEDS = {
  "gpui-kit-assets": {
    notice: "Lucide",
    what: "the Lucide icon set (ISC), some of whose icons derive from Feather (MIT)",
    file: "LICENSE-LUCIDE",
  },
};

/** Sections `resources/NOTICE` must carry for the native build. */
const NOTICES = ["GPUI", "Zed Industries", "gpui-kit", "Longbridge", "Lucide", "Feather", "THIRD-PARTY.txt"];

let failures = 0;
const fail = (why) => {
  failures++;
  console.log(`FAIL ${why}`);
};

/** Whether an SPDX expression is satisfied by ALLOWED. Accepts the old `A/B` form as `A OR B`. */
export function allowed(expression) {
  const tokens = expression.replace(/\s*\/\s*/g, " OR ").replace(/\(/g, " ( ").replace(/\)/g, " ) ").trim().split(/\s+/);
  let i = 0;
  const atom = () => {
    if (tokens[i] === "(") {
      i++;
      const v = or();
      if (tokens[i++] !== ")") throw new Error(`unbalanced ( in "${expression}"`);
      return v;
    }
    let id = tokens[i++];
    if (id === undefined) throw new Error(`"${expression}" ends early`);
    if (tokens[i] === "WITH") {
      id = `${id} WITH ${tokens[i + 1]}`;
      i += 2;
    }
    return ALLOWED.has(id);
  };
  const and = () => {
    let v = atom();
    while (tokens[i] === "AND") {
      i++;
      v = atom() && v;
    }
    return v;
  };
  const or = () => {
    let v = and();
    while (tokens[i] === "OR") {
      i++;
      v = and() || v;
    }
    return v;
  };
  const v = or();
  if (i !== tokens.length) throw new Error(`cannot read "${expression}" past "${tokens[i]}"`);
  return v;
}

function selfTest() {
  const cases = [
    ["MIT OR Apache-2.0", true],
    ["MIT/Apache-2.0", true],
    ["(MIT OR Apache-2.0) AND Unicode-3.0", true],
    ["Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT", true],
    ["GPL-3.0-only", false],
    ["MIT AND GPL-3.0-only", false],
    ["GPL-3.0-only OR MIT", true],
  ];
  for (const [e, want] of cases) {
    if (allowed(e) !== want) fail(`self-test: "${e}" read as ${!want}`);
  }
}

function shipped() {
  const r = spawnSync(
    "cargo",
    ["metadata", "--format-version", "1", "--locked", "--filter-platform", "x86_64-pc-windows-msvc"],
    { cwd: root, encoding: "utf8", maxBuffer: 1 << 30 },
  );
  if (r.status !== 0) {
    console.error(r.stderr);
    fail(`cargo metadata exited ${r.status}`);
    process.exit(1);
  }
  const meta = JSON.parse(r.stdout);
  const byId = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const members = new Set(meta.workspace_members);
  const roots = meta.packages.filter((p) => members.has(p.id) && ROOTS.includes(p.name)).map((p) => p.id);
  if (roots.length !== ROOTS.length) fail(`found ${roots.length} of the roots ${ROOTS.join(", ")}`);
  const seen = new Set();
  const stack = [...roots];
  while (stack.length) {
    const id = stack.pop();
    if (seen.has(id)) continue;
    seen.add(id);
    for (const d of nodes.get(id).deps) {
      if (d.dep_kinds.some((k) => k.kind === null)) stack.push(d.pkg);
    }
  }
  return [...seen]
    .filter((id) => !members.has(id))
    .map((id) => byId.get(id))
    .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version, undefined, { numeric: true }));
}

selfTest();
const crates = shipped();
if (crates.length < 100) fail(`only ${crates.length} shipped crates found; the GPUI tree alone is several hundred`);

const lines = [];
for (const p of crates) {
  if (!p.license) {
    fail(`${p.name} ${p.version} declares no licence${p.license_file ? ` (only a file, ${p.license_file})` : ""}`);
    continue;
  }
  let ok;
  try {
    ok = allowed(p.license);
  } catch (e) {
    fail(`${p.name} ${p.version}: ${e.message}`);
    continue;
  }
  if (!ok) fail(`${p.name} ${p.version} is under "${p.license}", outside the allowed licences`);
  const source = p.source?.startsWith("registry+") ? "crates.io" : p.source ? p.source : "vendor/ (a modified copy, see NOTICE)";
  lines.push(`${p.name} ${p.version} | ${p.license} | ${source}${p.repository ? ` | ${p.repository}` : ""}`);
}

const notice = existsSync(NOTICE) ? readFileSync(NOTICE, "utf8") : "";
for (const section of NOTICES) {
  if (!notice.includes(section)) fail(`resources/NOTICE does not mention ${section}`);
}
const embedded = [];
for (const p of crates) {
  const e = EMBEDS[p.name];
  if (!e) continue;
  if (!notice.includes(e.notice)) fail(`${p.name} embeds ${e.what}, and resources/NOTICE does not name ${e.notice}`);
  const file = join(dirname(p.manifest_path), e.file);
  if (!existsSync(file)) {
    fail(`${p.name} ${p.version} has no ${e.file} to ship`);
    continue;
  }
  embedded.push(`${p.name} ${p.version} embeds ${e.what}. Its ${e.file}:\n\n${readFileSync(file, "utf8").replace(/\r\n/g, "\n").trimEnd()}\n`);
}

const text = [
  "Third-party Rust crates in Sill's native build",
  "",
  "Generated by scripts/third-party.mjs from Cargo.lock: do not edit by hand.",
  "`npm run verify:licences` fails when this file is out of date.",
  "Sill itself is AGPL-3.0-only; resources/NOTICE carries the notices the",
  "licences below ask for, and LICENSE-APACHE-2.0.txt the Apache License text.",
  "",
  "Each line: crate, version | licence as the crate declares it | source.",
  "",
  ...lines,
  "",
  "Assets embedded under another licence",
  "",
  ...embedded,
].join("\n");

if (!existsSync(APACHE_FROM)) fail(`${APACHE_FROM} is missing (vendored at S0.3)`);
const apache = existsSync(APACHE_FROM) ? readFileSync(APACHE_FROM, "utf8").replace(/\r\n/g, "\n") : "";
if (apache && !/Apache License\s+Version 2\.0, January 2004/.test(apache)) fail(`${APACHE_FROM} is not the Apache License 2.0`);

const same = (path, want) => existsSync(path) && readFileSync(path, "utf8").replace(/\r\n/g, "\n") === want;
if (process.argv.includes("--check")) {
  if (!same(OUT, text)) fail("resources/THIRD-PARTY.txt is out of date: run `node scripts/third-party.mjs`");
  if (apache && !same(APACHE_OUT, apache)) fail("resources/LICENSE-APACHE-2.0.txt is out of date: run `node scripts/third-party.mjs`");
} else if (!failures) {
  writeFileSync(OUT, text);
  writeFileSync(APACHE_OUT, apache);
  console.log(`wrote ${OUT} (${lines.length} crates) and ${APACHE_OUT}`);
}

if (failures) {
  console.log(`${failures} FAILED`);
  process.exit(1);
}
console.log(`third-party: ${lines.length} crates, every licence allowed`);
