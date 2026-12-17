/**
 * The third-party notices the native build ships with.
 *
 * Writes two files from what a build of the crates that make the shipped executables
 * (`flashrail-native`, which is the app, and `flashrail-supervisor`) resolves for Windows, following normal
 * dependencies only (build and dev dependencies do not ship) with the features that build turns
 * on, read by `shipped-graph.mjs`:
 *
 * - `resources/THIRD-PARTY.txt`: every crate, its version, its licence as it declares it, where it
 *   comes from; then the licence and notice files of every crate whose licence asks for its notice
 *   in a binary (each distinct text once, under the crates that carry it); then the licence text
 *   of anything a crate embeds under another licence;
 * - `resources/LICENSE-APACHE-2.0.txt`: the Apache License 2.0, copied from the vendored
 *   `gpui-pre`, because Apache-2.0 section 4 has the licence travel with the work.
 *
 * A crate's notice is needed unless its licence can be met with `NO_NOTICE` licences alone
 * (Apache-2.0, whose text ships once, and the licences that ask for nothing): "MIT OR Apache-2.0"
 * needs none, "MIT" and "(Apache-2.0 OR MIT) AND BSD-3-Clause" do. A crate that needs it ships
 * its own `license-file`, `LICENSE*`, `COPYING*`, `COPYRIGHT*` and `NOTICE*` files, less any
 * that are only the Apache License; an Apache-2.0 crate ships its `NOTICE*` files (section
 * 4(d)). Proc-macro crates run at build time and are not in the binary, so they ship nothing.
 * An MPL-2.0 crate gets a line saying where its source is (section 3.2).
 *
 * It fails on a licence outside `ALLOWED`, on a crate with no licence field, on a crate that needs
 * its notice and carries no file for it (unless `UNPACKAGED_FILES` names it, with the file from its
 * repository in `scripts/licences/`), on
 * a crate known to embed assets under another licence (`EMBEDS`) whose notice `resources/NOTICE`
 * does not carry, and on a `NOTICE` that lacks one of `NOTICES`. Flashrail's own crates are
 * AGPL-3.0-only and listed in no file here.
 *
 *   node scripts/third-party.mjs          write both files
 *   node scripts/third-party.mjs --check  fail if either file differs from what would be written
 *   node scripts/third-party.mjs --package <dir>  fail if a built Flashrail package in <dir>
 *                                         lacks a file of `PACKAGE_CARRIES` (CB3 m8): the
 *                                         packaging step's gate, run on what it built
 */
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { selfTests as graphSelfTests, shippedGraph } from "./shipped-graph.mjs";

const root = resolve(import.meta.dirname, "..");
const OUT = join(root, "resources", "THIRD-PARTY.txt");
const APACHE_OUT = join(root, "resources", "LICENSE-APACHE-2.0.txt");
const APACHE_FROM = join(root, "vendor", "gpui-pre", "LICENSE-APACHE");
const NOTICE = join(root, "resources", "NOTICE");
const ROOTS = ["flashrail-native", "flashrail-supervisor", "flashrail-dictation"];

/** SPDX identifiers a shipped crate may be under (any one side of an OR, every side of an AND). */
const ALLOWED = new Set([
  "0BSD",
  "Apache-2.0",
  "Apache-2.0 WITH LLVM-exception",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "BSL-1.0",
  "bzip2-1.0.6",
  "CC0-1.0",
  "CDLA-Permissive-2.0",
  "ISC",
  "MIT",
  "MIT-0",
  "MPL-2.0",
  "Unicode-3.0",
  "Unlicense",
  "Zlib",
]);

/** Licences a crate can be shipped under in a binary with no notice of its own. */
const NO_NOTICE = new Set(["0BSD", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "CC0-1.0", "MIT-0", "Unlicense"]);

/**
 * Crates whose licence needs its notice and whose package carries no licence file: the licence
 * file from the crate's own repository, kept in `scripts/licences/`, for the version it was taken
 * for. `source` is where it came from: the commit the locked version was published from where
 * the file was there, otherwise the first commit that added it. A locked version other than
 * `version` fails, so a moved crate has its file taken again.
 */
const UNPACKAGED_FILES = {
  "clipboard-win": {
    version: "5.4.1",
    source: "https://github.com/DoumanAsh/clipboard-win/blob/3b27cf2bfd1adcfa6e0264eb51c1025ddaf0f342/LICENSE",
  },
  realfft: {
    version: "3.5.0",
    source: "https://github.com/HEnquist/realfft/blob/9fdcf59c60c7ecacbf75774d378a068811a2e6ea/LICENSE",
  },
  "rust-i18n-support": {
    version: "4.2.4",
    source: "https://github.com/longbridge/rust-i18n/blob/5f3ea5ba03395f2f2908e3587e01788cfdfd3555/LICENSE",
  },
  seahash: {
    version: "4.1.0",
    source: "https://gitlab.redox-os.org/redox-os/seahash/-/blob/3088c5c912b70b586d27bf553fbe964e025a2c89/LICENSE",
  },
  taffy: {
    version: "0.15.1",
    source: "https://github.com/DioxusLabs/taffy/blob/0064bd54cbe38bf1d8bcd6ec6ab0704d45fb048a/LICENSE",
  },
};

/** `UNPACKAGED_FILES` with each file's text, `{ name: { version, source, text } }`. */
function unpackagedTexts() {
  const out = {};
  for (const [name, one] of Object.entries(UNPACKAGED_FILES)) {
    const path = join(root, "scripts", "licences", `${name}.txt`);
    if (!existsSync(path)) {
      fail(`UNPACKAGED_FILES names ${name}, and scripts/licences/${name}.txt is missing`);
      continue;
    }
    out[name] = { ...one, text: readFileSync(path, "utf8") };
  }
  return out;
}

/** Crates that carry assets under a licence other than their own: the NOTICE section heading that names them, and the file whose text ships. */
const EMBEDS = {
  "gpui-kit-assets": {
    notice: "Lucide and Feather icons, via gpui-kit-assets",
    what: "the Lucide icon set (ISC), some of whose icons derive from Feather (MIT)",
    file: "LICENSE-LUCIDE",
  },
};

/**
 * Sections `resources/NOTICE` must carry for the native build: each heading as a whole line, and
 * inside that section (up to the next rule of dashes) each of its lines, the copyright first.
 */
const NOTICES = [
  { heading: "GPUI (gpui-pre and gpui-pre-windows in vendor/, and the gpui-pre-* crates", lines: ["Copyright 2022 - 2025 Zed Industries, Inc.", "LICENSE-APACHE-2.0.txt"] },
  { heading: "notify (notify 8.2.0 in vendor/)", lines: ["vendor/notify.json records", "its Windows loop waits with no timeout"] },
  { heading: "accesskit_windows (accesskit_windows 0.34.0 in vendor/)", lines: ["vendor/accesskit.json records", "a removed node's platform node is disconnected from UI Automation"] },
  { heading: "gpui-kit, gpui-base and gpui-component", lines: ["GPUI Kit and GPUI Component, by Longbridge", "LICENSE-APACHE-2.0.txt"] },
  { heading: "Lucide and Feather icons, via gpui-kit-assets", lines: ["Copyright (c) 2026 Lucide Icons and Contributors", "Copyright (c) 2013-present Cole Bemis"] },
  { heading: "Public Suffix List (vendor/public_suffix_list.dat)", lines: ["Mozilla Public License, v. 2.0", "Its source form is the file in", "ships beside this file as public_suffix_list.dat"] },
  {
    heading: "Search engine marks (Simple Icons 16.37.0, in crates/flashrail-native/src/ui/engines.rs)",
    lines: ["released under CC0 1.0 Universal", "Each is a trademark of its owner", "no endorsement by any of them is implied"],
  },
  { heading: "Every other Rust crate the native build ships", lines: ["THIRD-PARTY.txt"] },
];

/**
 * What a Flashrail package carries beside its executable, each byte for byte its file in
 * `resources/` (CB3 m8): the notices, the crates' licences, the Apache License text, and the
 * Public Suffix List's source form, which MPL 2.0 section 3.2 (a) asks to ship with the build.
 */
export const PACKAGE_CARRIES = ["NOTICE", "THIRD-PARTY.txt", "LICENSE-APACHE-2.0.txt", "public_suffix_list.dat"];

/** What the package in `dir` lacks of `PACKAGE_CARRIES` against `resources` (folders), one line each. */
export function packageGaps(dir, resources = join(root, "resources"), carries = PACKAGE_CARRIES) {
  const gaps = [];
  for (const name of carries) {
    const want = join(resources, name);
    const got = join(dir, name);
    if (!existsSync(got)) gaps.push(`the package in ${dir} lacks ${name}`);
    else if (!existsSync(want) || !readFileSync(got).equals(readFileSync(want))) gaps.push(`the package's ${name} is not resources/${name}`);
  }
  return gaps;
}

/** The text of the NOTICE section under `heading` (a whole line), up to the next rule, or null. */
export function noticeSection(notice, heading) {
  const lines = notice.replace(/\r\n/g, "\n").split("\n");
  const at = lines.indexOf(heading);
  if (at === -1) return null;
  const end = lines.findIndex((line, k) => k > at && /^-{10,}$/.test(line));
  // Joined with spaces, so a line the file wraps still matches.
  return lines.slice(at + 1, end === -1 ? lines.length : end).join(" ").replace(/\s+/g, " ");
}

/** What the NOTICE lacks of `NOTICES`, one line each. */
export function noticeGaps(notice, wanted = NOTICES) {
  const gaps = [];
  for (const { heading, lines } of wanted) {
    const body = noticeSection(notice, heading);
    if (body === null) {
      gaps.push(`resources/NOTICE has no section headed "${heading}"`);
      continue;
    }
    for (const line of lines) if (!body.includes(line)) gaps.push(`resources/NOTICE's section "${heading}" lacks "${line}"`);
  }
  return gaps;
}

let failures = 0;
const fail = (why) => {
  failures++;
  console.log(`FAIL ${why}`);
};

/** Whether an SPDX expression is satisfied by ALLOWED. Accepts the old `A/B` form as `A OR B`. */
export function allowed(expression) {
  return satisfied(expression, (id) => ALLOWED.has(id));
}

/** Whether the crate can be shipped under licences that need no notice of its own. */
export function noticeFree(expression) {
  return satisfied(expression, (id) => NO_NOTICE.has(id));
}

/** Whether an SPDX expression holds when each identifier's truth is `ok(id)`. */
function satisfied(expression, ok) {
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
    return ok(id);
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

/** A crate's licence and notice files beside its manifest, `{ name, text }`, in name order. */
function licenceFiles(p) {
  const dir = dirname(p.manifest_path);
  const names = new Set(p.license_file ? [p.license_file] : []);
  for (const name of readdirSync(dir).sort()) {
    if (/^(licen[cs]e|copying|copyright|notice)/i.test(name)) names.add(name);
  }
  const out = [];
  for (const name of names) {
    const path = join(dir, name);
    if (existsSync(path) && statSync(path).isFile()) out.push({ name, text: readFileSync(path, "utf8") });
  }
  return out;
}

const flat = (text) => text.replace(/\r\n/g, "\n").trimEnd();
/** A file that is the Apache License itself, which LICENSE-APACHE-2.0.txt already carries. */
const apacheText = (text) => /^\s*Apache License\s+Version 2\.0, January 2004/.test(text);

/**
 * What the shipped crates' licences ask the binary to carry. `filesOf(p)` gives a crate's licence
 * files. Returns `texts`, each distinct text (by sha256 of its words) with the crates carrying
 * it; `sources`, a line for each MPL-2.0 crate; and `problems`.
 */
export function attribution(crates, filesOf, unpackaged) {
  const texts = new Map();
  const sources = [];
  const problems = [];
  const add = (text, carrier) => {
    const key = createHash("sha256").update(text.replace(/\s+/g, " ").trim()).digest("hex");
    const one = texts.get(key) ?? { text, carriers: [] };
    one.carriers.push(carrier);
    texts.set(key, one);
  };
  for (const p of crates) {
    if (!p.license) continue;
    const label = `${p.name} ${p.version}`;
    if (/\bMPL-2\.0\b/.test(p.license)) {
      sources.push(`${label} (${p.license}): https://crates.io/crates/${p.name}/${p.version}${p.repository ? ` and ${p.repository}` : ""}`);
    }
    if (p.targets?.length && p.targets.every((t) => t.kind.includes("proc-macro"))) continue;
    let free;
    try {
      free = noticeFree(p.license);
    } catch {
      continue;
    }
    const files = filesOf(p).filter((one) => !apacheText(one.text));
    const ship = free ? files.filter((one) => /^notice/i.test(one.name)) : files;
    for (const one of ship) add(flat(one.text), `${label} (${one.name})`);
    if (free || ship.length) continue;
    const kept = unpackaged[p.name];
    if (kept && kept.version === p.version) {
      add(flat(kept.text), `${label} (its package carries no licence file: the LICENSE from its repository, ${kept.source})`);
      continue;
    }
    problems.push(
      kept
        ? `${label}'s licence file in scripts/licences/ was taken for ${kept.version}; take it again from its repository at ${p.version}`
        : `${label} is under "${p.license}", which asks for its notice in the binary, and its package carries no licence file; ` +
            "take the file from its repository at that version into scripts/licences/ and name it in UNPACKAGED_FILES",
    );
  }
  for (const name of Object.keys(unpackaged)) {
    const p = crates.find((one) => one.name === name);
    if (!p) problems.push(`UNPACKAGED_FILES names ${name}, which the build no longer ships`);
    else if (filesOf(p).some((one) => !apacheText(one.text))) problems.push(`UNPACKAGED_FILES names ${name}, whose package now carries a licence file`);
  }
  return { texts, sources, problems };
}

function selfTest() {
  const crate = (name, license, kind = "lib") => ({ name, version: "1.0.0", license, targets: [{ kind: [kind] }] });
  const mit = [{ name: "LICENSE-MIT", text: "Copyright (c) A\n\nPermission is hereby granted" }];
  const apache = [{ name: "LICENSE-APACHE", text: "                              Apache License\n                        Version 2.0, January 2004\n" }];
  const files = { mit, "mit-too": mit, "only-apache": apache, notice: [...apache, { name: "NOTICE", text: "Copyright N" }] };
  const run = (crates, unpackaged = {}) => attribution(crates, (p) => files[p.name] ?? [], unpackaged);
  const kept = (version) => ({ version, source: "https://example.invalid/LICENSE", text: "MIT License\n\nCopyright (c) K" });
  const notices = [
    ["MIT with its file", run([crate("mit", "MIT")]), 0, 1],
    ["MIT with no file", run([crate("bare", "MIT")]), 1, 0],
    ["MIT whose only file is the Apache licence", run([crate("only-apache", "MIT")]), 1, 0],
    ["MIT OR Apache-2.0 with no file", run([crate("bare", "MIT OR Apache-2.0")]), 0, 0],
    ["a BSD half that is mandatory", run([crate("bare", "(Apache-2.0 OR MIT) AND BSD-3-Clause")]), 1, 0],
    ["Apache-2.0 ships its NOTICE", run([crate("notice", "Apache-2.0")]), 0, 1],
    ["a proc-macro ships nothing", run([crate("bare", "MIT", "proc-macro")]), 0, 0],
    ["one text for two crates", run([crate("mit", "MIT"), crate("mit-too", "MIT")]), 0, 1],
    ["an unpackaged MIT crate", run([crate("bare", "MIT")], { bare: kept("1.0.0") }), 0, 1],
    ["an unpackaged crate whose file was taken for another version", run([crate("bare", "MIT")], { bare: kept("0.9.0") }), 1, 0],
    ["a stale unpackaged entry", run([crate("mit", "MIT")], { mit: kept("1.0.0"), gone: kept("1.0.0") }), 2, 1],
  ];
  for (const [name, got, problems, texts] of notices) {
    if (got.problems.length !== problems || got.texts.size !== texts) {
      fail(`self-test "${name}": ${got.problems.length} problem(s) and ${got.texts.size} text(s), not ${problems} and ${texts}`);
    }
  }
  if (run([crate("mpl", "MPL-2.0")]).sources.length !== 1) fail('self-test "an MPL-2.0 crate says where its source is"');

  const want = [{ heading: "Icons, via kit", lines: ["Copyright (c) 2026 Icon Makers"] }];
  const rule = "-".repeat(20);
  const sections = [
    ["a NOTICE with the section and its copyright", `A\n\nIcons, via kit\n\nCarries icons, Copyright (c) 2026 Icon\nMakers.\n${rule}\nB\n`, 0],
    ["a NOTICE naming the words only in another section", `Other\n\nIcons, via kit are elsewhere. Copyright (c) 2026 Icon Makers\n${rule}\n`, 1],
    ["a NOTICE whose section lost its copyright", `Icons, via kit\n\nCarries icons.\n${rule}\nCopyright (c) 2026 Icon Makers\n`, 1],
  ];
  for (const [name, text, gaps] of sections) {
    if (noticeGaps(text, want).length !== gaps) fail(`self-test "${name}": ${noticeGaps(text, want).length} gap(s), not ${gaps}`);
  }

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

  // The package gate (CB3 m8): every file, then one missing, then one that is another file.
  const scratch = mkdtempSync(join(tmpdir(), "third-party-"));
  try {
    const resources = join(scratch, "resources");
    const pkg = join(scratch, "package");
    mkdirSync(resources);
    mkdirSync(pkg);
    for (const name of PACKAGE_CARRIES) {
      writeFileSync(join(resources, name), name);
      writeFileSync(join(pkg, name), name);
    }
    const packages = [
      ["a package carrying every file", () => {}, 0],
      ["a package without the list", () => rmSync(join(pkg, "public_suffix_list.dat")), 1],
      ["a package with another list", () => writeFileSync(join(pkg, "public_suffix_list.dat"), "another list"), 1],
      ["a package without NOTICE either", () => rmSync(join(pkg, "NOTICE")), 2],
    ];
    for (const [name, change, gaps] of packages) {
      change();
      const got = packageGaps(pkg, resources).length;
      if (got !== gaps) fail(`self-test "${name}": ${got} gap(s), not ${gaps}`);
    }
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

function shipped() {
  const graphMissed = graphSelfTests();
  if (graphMissed.length) fail(`shipped-graph self-test: ${graphMissed.join("; ")}`);
  let meta;
  try {
    // The graph a build of the roots resolves, not the workspace's: a feature only a test turns
    // on would otherwise bring its packages into the notice.
    meta = shippedGraph(root, ROOTS, { edges: "normal" });
  } catch (e) {
    fail(e.message);
    process.exit(1);
  }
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
for (const gap of noticeGaps(notice)) fail(gap);
// MPL 2.0 section 3.2 (a): the list's source form ships beside NOTICE, the very file the build
// reads (CB2B m6).
{
  const read = (path) => (existsSync(path) ? readFileSync(path) : null);
  const built = read(join(root, "vendor", "public_suffix_list.dat"));
  const shipped = read(join(root, "resources", "public_suffix_list.dat"));
  if (!built || !shipped || !built.equals(shipped)) {
    fail("resources/public_suffix_list.dat is not byte for byte vendor/public_suffix_list.dat, the list the build reads");
  }
}
const embedded = [];
for (const p of crates) {
  const e = EMBEDS[p.name];
  if (!e) continue;
  if (noticeSection(notice, e.notice) === null) fail(`${p.name} embeds ${e.what}, and resources/NOTICE has no section headed "${e.notice}"`);
  const file = join(dirname(p.manifest_path), e.file);
  if (!existsSync(file)) {
    fail(`${p.name} ${p.version} has no ${e.file} to ship`);
    continue;
  }
  embedded.push(`${p.name} ${p.version} embeds ${e.what}. Its ${e.file}:\n\n${readFileSync(file, "utf8").replace(/\r\n/g, "\n").trimEnd()}\n`);
}

const owed = attribution(crates, licenceFiles, unpackagedTexts());
for (const problem of owed.problems) fail(problem);
const owedTexts = [...owed.texts.values()]
  .sort((a, b) => a.carriers[0].localeCompare(b.carriers[0]))
  .map((one) => `== ${one.carriers.join(", ")} ==\n\n${one.text}\n`);

const text = [
  "Third-party Rust crates in Flashrail's native build",
  "",
  "Generated by scripts/third-party.mjs from Cargo.lock: do not edit by hand.",
  "`npm run verify:licences` fails when this file is out of date.",
  "Flashrail itself is AGPL-3.0-only; resources/NOTICE carries the notices the",
  "licences below ask for, and LICENSE-APACHE-2.0.txt the Apache License text.",
  "",
  "Each line: crate, version | licence as the crate declares it | source.",
  "",
  ...lines,
  "",
  "Licence and notice files",
  "",
  "The copyright notices, conditions and disclaimers of the crates above whose",
  "licences ask for them in a binary, each text once, under the crates that carry it.",
  "A crate that may be used under Apache-2.0 is covered by LICENSE-APACHE-2.0.txt",
  "and adds only its NOTICE files. Proc-macro crates run while building and are",
  "not part of the program.",
  "",
  ...owedTexts,
  "Where the source of the MPL-2.0 crates is",
  "",
  ...owed.sources,
  "",
  "Assets embedded under another licence",
  "",
  ...embedded,
].join("\n");

if (!existsSync(APACHE_FROM)) fail(`${APACHE_FROM} is missing (scripts/vendor-gpui.mjs writes it)`);
const apache = existsSync(APACHE_FROM) ? readFileSync(APACHE_FROM, "utf8").replace(/\r\n/g, "\n") : "";
if (apache && !/Apache License\s+Version 2\.0, January 2004/.test(apache)) fail(`${APACHE_FROM} is not the Apache License 2.0`);

const same = (path, want) => existsSync(path) && readFileSync(path, "utf8").replace(/\r\n/g, "\n") === want;
for (const name of PACKAGE_CARRIES) {
  if (!existsSync(join(root, "resources", name))) fail(`resources/${name}, which a package carries, is missing`);
}
const packageAt = process.argv.indexOf("--package");
if (packageAt >= 0) {
  const dir = process.argv[packageAt + 1];
  if (!dir) fail("--package needs the folder of the package built");
  else for (const gap of packageGaps(resolve(dir))) fail(gap);
} else if (process.argv.includes("--check")) {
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
