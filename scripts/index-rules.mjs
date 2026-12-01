/**
 * The file index's own rules, run by `verify:source` (design F1 3.1, 11.1, card F1.1).
 *
 * - The reference model shares no code with the index: nothing under
 *   `crates/flashrail-match/` names `flashrail_index` or `flashrail-index`, so a window, a row or
 *   a verdict can never be read back from the index it checks. The model's windows coming from
 *   its own operations (`windows_come_from_the_model`) rests on this rule.
 * - `flashrail-index` has no tokio and no GPUI, and Win32 only under `src/platform/windows/`:
 *   no `windows::`, `windows_sys::`, `windows_targets::`, `windows_core::`, `winapi::`,
 *   `#[link(` or `extern "system"` anywhere else in its sources.
 * - `flashrail-index` takes `flashrail-match`'s `reference` feature only as a dev-dependency.
 * - The engine swallows no `io.storage()` result and panics on no mapped view.
 *
 * Each rule is a function over text, handed its planted fault by `selfTests`.
 */
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";
import { code } from "./core-rules.mjs";

const root = resolve(import.meta.dirname, "..");
const MATCH = "crates/flashrail-match";
const INDEX = "crates/flashrail-index";
const INDEX_MANIFEST = `${INDEX}/Cargo.toml`;
const WINDOWS = `${INDEX}/src/platform/windows/`;

const lineOf = (text, at) => text.slice(0, at).split("\n").length;
const problem = (file, line, what) => ({ file, line, what });
const readText = (path) => readFileSync(join(root, path), "utf8").replace(/\r\n/g, "\n");

/** The fewest `.rs` files each walk may find before it is reading nothing. */
export const MIN_FILES = { [MATCH]: 12, [INDEX]: 14 };

function walk(dir, out = []) {
  const full = join(root, dir);
  if (!existsSync(full)) return out;
  for (const name of readdirSync(full)) {
    if (name === "target" || name === ".claude" || name === "node_modules") continue;
    const path = `${dir}/${name}`;
    if (statSync(join(root, path)).isDirectory()) walk(path, out);
    else if (path.endsWith(".rs")) out.push(path);
  }
  return out;
}

/** No source of `flashrail-match` names the index. */
export function referenceIsolation(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith(`${MATCH}/`)) continue;
    const lexed = code(text);
    const hit = /\bflashrail_index\b|\bflashrail-index\b/.exec(lexed);
    if (hit) {
      found.push(
        problem(
          path,
          lineOf(text, hit.index),
          "names the file index from flashrail-match: the reference model and its windows share no code with the index (design 11.1), so nothing here may read from it",
        ),
      );
    }
  }
  return found;
}

/** No tokio or GPUI in the index, and Win32 only under `platform/windows/`. */
export function indexSeams(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith(`${INDEX}/src/`)) continue;
    const lexed = code(text);
    for (const hit of lexed.matchAll(/\b(tokio|gpui[A-Za-z0-9_]*)\s*::/g)) {
      found.push(problem(path, lineOf(text, hit.index), `uses ${hit[1]}: flashrail-index has no tokio and no GPUI (design 3.1)`));
    }
    if (path.startsWith(WINDOWS)) continue;
    for (const hit of lexed.matchAll(/\b(?:windows(?:_sys|_targets|_core)?|winapi)\s*::|#\s*\[\s*link\s*\(|\bextern\s+"system"/g)) {
      found.push(
        problem(path, lineOf(text, hit.index), "calls Win32 outside src/platform/windows/: the engine runs over the platform traits only (design 3.1)"),
      );
    }
  }
  return found;
}

/** A Storage result nobody reads, in each shape a statement can hide one. */
const SWALLOWED = [
  ["`let _ = ...storage()`", /\blet\s+_\w*\s*=[^;]*\.storage\s*\(\s*\)/g],
  ["`_ = ...storage()`", /[;{}]\s*_\s*=(?!>)[^;]*\.storage\s*\(\s*\)/g],
  ["`...storage()....ok()`", /\.storage\s*\(\s*\)[^;]*\.ok\s*\(\s*\)/g],
];

/** No swallowed Storage calls or `.expect("mapped` panics under `src/engine/` (card F1.2b). */
export function engineSafety(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith(`${INDEX}/src/engine/`)) continue;
    const lexed = code(text);
    for (const [shape, rule] of SWALLOWED) {
      for (const hit of lexed.matchAll(rule)) {
        found.push(
          problem(
            path,
            lineOf(text, hit.index),
            `swallows a Storage result via ${shape}: propagate StoreError::Stopped cleanly`,
          ),
        );
      }
    }
    for (const hit of text.matchAll(/\.expect\s*\(\s*"mapped/g)) {
      found.push(
        problem(
          path,
          lineOf(text, hit.index),
          'panics on a mapped view via `.expect("mapped`: return Result<..., StoreError> instead',
        ),
      );
    }
  }
  return found;
}

/** Where the scope's one rule may be spelled out: `step` lives in `scope.rs`, the kinds in
 * `records.rs`, the follower's filters in `crawl.rs` (SECTION-SCOPE 4.2). */
const RULE_HOMES = ["scope.rs", "records.rs", "crawl.rs"].map((name) => `${INDEX}/src/engine/${name}`);
const OUTSIDE_THE_RULE = [
  ["`excludes_components`", /\bexcludes_components\b/g],
  ["`Predicate::new`", /\bPredicate\s*::\s*new\b/g],
  ["`Kind::Chain`", /\bKind\s*::\s*Chain\b/g],
];

/** No judging of the scope in `src/engine/` but by `scope::step` (card F1.2b, SECTION-SCOPE 4.2). */
export function oneRule(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith(`${INDEX}/src/engine/`) || RULE_HOMES.includes(path)) continue;
    const lexed = code(text);
    for (const [shape, rule] of OUTSIDE_THE_RULE) {
      for (const hit of lexed.matchAll(rule)) {
        found.push(
          problem(path, lineOf(text, hit.index), `uses ${shape} outside the scope's one rule: judge by scope::step (SECTION-SCOPE 4.2)`),
        );
      }
    }
  }
  return found;
}

/** The `reference` feature reaches the index only through its dev-dependencies. */
export function referenceOnlyInTests(manifest, path = INDEX_MANIFEST) {
  const found = [];
  let table = "";
  for (const [at, line] of manifest.split("\n").entries()) {
    const header = /^\s*\[([^\]]+)\]/.exec(line);
    if (header) {
      table = header[1].trim();
      continue;
    }
    if (/\breference\b/.test(line.replace(/#.*$/, "")) && /flashrail-match/.test(line) && table !== "dev-dependencies") {
      found.push(problem(path, at + 1, `takes flashrail-match's reference feature in [${table}]: only [dev-dependencies] may (design 3.1)`));
    }
    if (/^\s*(tokio|gpui[A-Za-z0-9_-]*)\s*=/.test(line) && table === "dependencies") {
      found.push(problem(path, at + 1, "depends on tokio or GPUI: flashrail-index has neither (design 3.1)"));
    }
  }
  return found;
}

export function indexProblems() {
  const matchFiles = walk(MATCH);
  const indexFiles = walk(INDEX);
  const counts = { [MATCH]: matchFiles.length, [INDEX]: indexFiles.length };
  const found = [];
  for (const [dir, min] of Object.entries(MIN_FILES)) {
    if (counts[dir] < min) found.push(problem(dir, null, `the walk read ${counts[dir]} files here, fewer than its committed ${min}`));
  }
  const files = [...matchFiles, ...indexFiles].map((path) => ({ path, text: readText(path) }));
  found.push(...referenceIsolation(files));
  found.push(...indexSeams(files));
  found.push(...engineSafety(files));
  found.push(...oneRule(files));
  if (existsSync(join(root, INDEX_MANIFEST))) found.push(...referenceOnlyInTests(readText(INDEX_MANIFEST)));
  else found.push(problem(INDEX_MANIFEST, null, "is not there"));
  return { problems: found, counts };
}

/** Each rule handed the fault it exists for, and a clean case it must pass. */
export function selfTests() {
  const failed = [];
  let ran = 0;
  const expect = (what, got, faulty) => {
    ran += 1;
    if ((got.length > 0) !== faulty) failed.push(problem("scripts/index-rules.mjs", null, `self-test failed: ${what}`));
  };
  const rs = (path, text) => [{ path, text }];
  expect(
    "the reference importing the index",
    referenceIsolation(rs(`${MATCH}/src/reference/windows.rs`, "use flashrail_index::engine::publish;\n")),
    true,
  );
  expect(
    "the reference naming the index in a path",
    referenceIsolation(rs(`${MATCH}/src/reference/model.rs`, "fn f() { let x = flashrail_index::platform::fake::Fake::new(1); }\n")),
    true,
  );
  expect("the index named in a comment", referenceIsolation(rs(`${MATCH}/src/reference/model.rs`, "// flashrail_index reads this\n")), false);
  expect("the index's own crate", referenceIsolation(rs(`${INDEX}/src/lib.rs`, "use flashrail_index::platform;\n")), false);
  expect("tokio in the index", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "fn f() { tokio::spawn(async {}); }\n")), true);
  expect("GPUI in the index", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "use gpui::App;\n")), true);
  expect("Win32 in the engine", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "use windows::Win32::Foundation::HANDLE;\n")), true);
  expect("a link block in the engine", indexSeams(rs(`${INDEX}/src/engine/x.rs`, '#[link(name = "ntdll")]\nextern "system" { fn f(); }\n')), true);
  expect("windows_targets in the engine", indexSeams(rs(`${INDEX}/src/engine/x.rs`, 'windows_targets::link!("kernel32.dll" "system" fn f());\n')), true);
  expect("winapi in the engine", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "use winapi::um::fileapi::CreateFileW;\n")), true);
  expect("windows_core in the engine", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "fn f() -> windows_core::Result<()> { Ok(()) }\n")), true);
  expect("a name ending in windows_core", indexSeams(rs(`${INDEX}/src/engine/x.rs`, "fn f() { my_windows_core::run(); }\n")), false);
  expect("Win32 under platform/windows", indexSeams(rs(`${WINDOWS}journal.rs`, "use windows::Win32::Foundation::HANDLE;\n")), false);
  expect("Win32 named in a string", indexSeams(rs(`${INDEX}/src/engine/x.rs`, 'const S: &str = "windows::Win32";\n')), false);
  expect(
    "the reference feature as a normal dependency",
    referenceOnlyInTests('[dependencies]\nflashrail-match = { path = "../flashrail-match", features = ["reference"] }\n'),
    true,
  );
  expect(
    "the reference feature as a dev-dependency",
    referenceOnlyInTests('[dependencies]\nflashrail-match = { path = "../flashrail-match" }\n\n[dev-dependencies]\nflashrail-match = { path = "../flashrail-match", features = ["reference"] }\n'),
    false,
  );
  expect("tokio in the manifest", referenceOnlyInTests('[dependencies]\ntokio = "1"\n'), true);
  expect(
    "swallowed io.storage() call in the engine",
    engineSafety(rs(`${INDEX}/src/engine/index.rs`, "fn f(io: &mut dyn EngineIo) { let _ = io.storage().close(\"a\"); }\n")),
    true,
  );
  expect(
    "a swallowed io.storage() call over several lines",
    engineSafety(rs(`${INDEX}/src/engine/index.rs`, "fn f(io: &mut dyn EngineIo) {\n    let _ = io\n        .storage()\n        .close(\"a\");\n}\n")),
    true,
  );
  for (const hidden of [
    "fn f(io: &mut dyn EngineIo) { let _closed = io.storage().close(\"a\"); }\n",
    "fn f(io: &mut dyn EngineIo) { _ = io.storage().close(\"a\"); }\n",
    "fn f(io: &mut dyn EngineIo) { io.storage().close(\"a\").ok(); }\n",
  ]) {
    expect(`a swallowed io.storage() call: ${hidden.trim()}`, engineSafety(rs(`${INDEX}/src/engine/index.rs`, hidden)), true);
  }
  expect(
    "a match arm before an io.storage() call",
    engineSafety(rs(`${INDEX}/src/engine/index.rs`, "fn f(io: &mut dyn EngineIo) { match 1 { 0 => {} _ => {} }\n match 1 { 0 => {}\n _ => io.storage().close(\"a\") } }\n")),
    false,
  );
  expect(
    "a named and read io.storage() result",
    engineSafety(rs(`${INDEX}/src/engine/index.rs`, "fn f(io: &mut dyn EngineIo) -> Result<(), StoreError> { let closed = io.storage().close(\"a\"); closed }\n")),
    false,
  );
  expect(
    "propagated io.storage() call in the engine",
    engineSafety(rs(`${INDEX}/src/engine/index.rs`, "fn f(io: &mut dyn EngineIo) -> Result<(), StoreError> { io.storage().close(\"a\") }\n")),
    false,
  );
  expect(
    'expect("mapped...") panic in the engine',
    engineSafety(rs(`${INDEX}/src/engine/tables.rs`, 'fn f(io: &dyn Storage, m: MapId) -> &[u8] { io.mapped(m).expect("mapped table") }\n')),
    true,
  );
  expect(
    "propagated mapped() call in the engine",
    engineSafety(rs(`${INDEX}/src/engine/tables.rs`, "fn f(io: &dyn Storage, m: MapId) -> Result<&[u8], StoreError> { io.mapped(m) }\n")),
    false,
  );
  expect("Kind::Chain in the index", oneRule(rs(`${INDEX}/src/engine/index.rs`, "fn f(k: Kind) -> bool { k == Kind::Chain }\n")), true);
  expect("Kind::Chain wrapped", oneRule(rs(`${INDEX}/src/engine/tree.rs`, "fn f(k: Kind) -> bool {\n    k == Kind\n        ::Chain\n}\n")), true);
  expect("Predicate::new in the engine", oneRule(rs(`${INDEX}/src/engine/index.rs`, "fn f() { let p = Predicate::new(&[], &[]); }\n")), true);
  expect("excludes_components in the engine", oneRule(rs(`${INDEX}/src/engine/publish.rs`, 'fn f(p: &Predicate) -> bool { p.excludes_components(["a"].into_iter()) }\n')), true);
  expect("Kind::Chain in scope.rs", oneRule(rs(`${INDEX}/src/engine/scope.rs`, "fn f(k: Kind) -> bool { k == Kind::Chain }\n")), false);
  expect("Kind::Chain in a comment", oneRule(rs(`${INDEX}/src/engine/tree.rs`, "// Kind::Chain\nfn f() {}\n")), false);
  expect("Kind::Chain in a test", oneRule(rs(`${INDEX}/tests/f12.rs`, "fn f(k: Kind) -> bool { k == Kind::Chain }\n")), false);
  return { problems: failed, ran };
}
