/**
 * Every test v0.4.8 ran still runs, after the brain moved into `flashrail-core`.
 *
 * `scripts/test-names.mjs` compares the names cargo lists now with the names
 * recorded in `binaries`. This compares `binaries` with what v0.4.8 itself
 * ran, recorded in `baseline` before anything moved, through the renames since:
 * the library `sill_lib` became `flashrail_core`, every `tests/` binary kept its
 * name under `flashrail-core`, and a test whose name said Sill says Flashrail
 * (`renamed`). A v0.4.8 test may be absent only when
 * `retired` names it with a reason. So a test lost in the move, or moved from
 * run to ignored, fails here by name, which a count would not show.
 *
 *   node scripts/test-names-baseline.mjs           every verify: nothing lost
 *   node scripts/test-names-baseline.mjs --exact   the moving commit: nothing lost and nothing added
 */
import { readFileSync } from "node:fs";

const FILE = "scripts/test-names.json";
const exact = process.argv.includes("--exact");

/**
 * Where each v0.4.8 binary is now. Every `sill/test/<name>` is
 * `flashrail-core/test/<name>`; the two below are the exceptions.
 */
const MOVED = {
  "sill/lib/sill_lib": { to: "flashrail-core/lib/flashrail_core", why: "the library is named flashrail_core since the move" },
  "sill/bin/sill": {
    to: null,
    why:
      "the Tauri app's binary; `src-tauri/src/main.rs` stays in the frozen tree, and flashrail-core's " +
      "only binary, flashrail-mcp-bridge, is `test = false`",
  },
};

/** The v0.4.8 tests the move retired; `--exact` holds `retired` for the library to this list. */
const RETIRED_BY_THE_MOVE = [
  "suite::acl_parity::every_declared_window_can_invoke",
  "suite::acl_parity::every_window_an_approval_card_can_appear_in_exists",
  "suite::acl_parity::no_capability_names_a_window_that_does_not_exist",
  "suite::startup_order::the_first_questions_are_answerable_before_the_first_window",
  "suite::startup_order::the_state_is_managed_between_building_and_running",
  "suite::window_reach::no_window_is_granted_something_its_route_never_calls",
  "suite::window_reach::the_windows_are_served_with_a_content_security_policy",
];

function movedTo(key) {
  if (key in MOVED) return MOVED[key].to;
  const [pkg, kind, target] = key.split("/");
  if (pkg === "sill" && kind === "test") return `flashrail-core/test/${target}`;
  return undefined;
}

/** A v0.4.8 test's name now: Sill's name in it is Flashrail's, as a word or a camel-case part. */
export function renamed(name) {
  const cases = { sill: "flashrail", Sill: "Flashrail", SILL: "FLASHRAIL" };
  return name.replace(
    /(?<![A-Za-z])(sill|Sill|SILL)(?![a-rt-z])(?!s[a-z])|(?<=[a-z])(Sill)(?![a-rt-z])(?!s[a-z])/g,
    (_, word, camel) => cases[word ?? camel],
  );
}

/** The problems with a record, as a function of it alone, so it can be tested without a file. */
export function judge(record, { exact }) {
  const problems = [];
  const baseline = record.baseline?.binaries;

  if (!baseline || Object.keys(baseline).length === 0) {
    return [`${FILE} has no baseline, so nothing says what v0.4.8 ran`];
  }

  const retired = new Map();
  for (const entry of record.retired ?? []) {
    if (typeof entry.reason !== "string" || entry.reason.trim().length < 12) {
      problems.push(`retired ${entry.binary} ${entry.name} has no reason worth the name`);
    }
    retired.set(`${entry.binary}\u0000${entry.name}`, entry);
  }
  const isRetired = (from, to, name) =>
    retired.has(`${from}\u0000${name}`) || (to !== null && retired.has(`${to}\u0000${name}`));

  const extra = new Map();
  for (const entry of record.outsideBaseline ?? []) {
    const list = extra.get(entry.binary) ?? [];
    list.push(entry.name);
    extra.set(entry.binary, list);
  }

  const owed = new Map();

  for (const [from, lists] of Object.entries(baseline)) {
    const to = movedTo(from);

    if (to === undefined) {
      problems.push(`${from} ran on v0.4.8 and the map in scripts/test-names-baseline.mjs has no place for it`);
      continue;
    }

    const names = [...lists.run, ...lists.ignored, ...(extra.get(from) ?? [])];

    if (to === null) {
      for (const name of names) {
        if (!isRetired(from, null, name)) problems.push(`${from} ${name} has nowhere to run and is not retired`);
      }
      continue;
    }

    const now = record.binaries?.[to];
    if (!now) {
      if (names.some((name) => !isRetired(from, to, name))) problems.push(`${to} is missing, so ${from}'s tests no longer run`);
      continue;
    }

    const want = owed.get(to) ?? new Set();
    owed.set(to, want);

    for (const [list, wanted] of [["run", lists.run], ["ignored", lists.ignored]]) {
      for (const name of wanted) {
        const as = renamed(name);
        want.add(as);
        if (isRetired(from, to, name)) continue;
        if (now[list].includes(as)) continue;
        const other = list === "run" ? "ignored" : "run";
        problems.push(
          now[other].includes(as)
            ? `${to} ${as} moved from ${list} to ${other}`
            : `${to} ${as} ran on v0.4.8 (as ${name}) and is gone, with no line in retired saying why`,
        );
      }
    }

    for (const name of extra.get(from) ?? []) {
      const as = renamed(name);
      want.add(as);
      if (isRetired(from, to, name)) continue;
      if (!now.run.includes(as) && !now.ignored.includes(as)) {
        problems.push(`${to} ${name} was added outside the baseline and is gone, with no line in retired saying why`);
      }
    }
  }

  if (exact) {
    for (const [to, want] of owed) {
      const now = record.binaries[to];
      for (const name of [...now.run, ...now.ignored]) {
        if (!want.has(name)) problems.push(`${to} ${name} is new; the moving commit moves tests and adds none`);
      }
    }

    for (const key of Object.keys(record.binaries ?? {})) {
      if (key.startsWith("flashrail-core/") && !owed.has(key)) problems.push(`${key} is a flashrail-core binary v0.4.8 did not have`);
    }

    const at = (record.retired ?? []).filter((entry) => entry.binary === "sill/lib/sill_lib").map((entry) => entry.name).sort();
    if (JSON.stringify(at) !== JSON.stringify([...RETIRED_BY_THE_MOVE].sort())) {
      problems.push(`retired for sill/lib/sill_lib is [${at.join(", ")}], not the seven the move retired`);
    }
  }

  return problems;
}

/** The judge refuses what it exists to refuse. */
function selfTest() {
  const record = {
    baseline: { from: "self-test", binaries: { "sill/test/a": { run: ["one", "two"], ignored: ["three"] } } },
    binaries: { "flashrail-core/test/a": { run: ["one"], ignored: ["two", "three"] } },
    outsideBaseline: [],
    retired: [],
  };
  const said = judge(record, { exact: false });
  if (said.length !== 1 || !said[0].includes("moved from run to ignored")) return "a test moved to ignored was not refused";

  record.binaries["flashrail-core/test/a"] = { run: ["one", "two"], ignored: [] };
  if (judge(record, { exact: false }).length !== 1) return "a lost ignored test was not refused";

  record.binaries["flashrail-core/test/a"] = { run: ["one", "two", "four"], ignored: ["three"] };
  if (judge(record, { exact: false }).length !== 0) return "an added test was refused outside --exact";
  if (judge(record, { exact: true }).filter((p) => p.includes("is new")).length !== 1) return "--exact let a new test through";

  record.baseline.binaries["sill/test/a"] = { run: ["sills_own_window", "a_sill_tool"], ignored: ["silly"] };
  record.binaries["flashrail-core/test/a"] = { run: ["a_flashrail_tool", "flashrails_own_window"], ignored: ["silly"] };
  if (judge(record, { exact: false }).length !== 0) return "a test renamed with the product was refused";
  if (judge(record, { exact: true }).some((p) => p.includes("is new"))) return "--exact took a renamed test for a new one";
  record.binaries["flashrail-core/test/a"] = { run: ["a_sill_tool", "flashrails_own_window"], ignored: ["silly"] };
  if (judge(record, { exact: false }).length !== 1) return "a test still named for Sill passed as renamed";
  return null;
}

const self = selfTest();
if (self) {
  console.error(`test-names-baseline self-test: ${self}`);
  process.exit(1);
}

const record = JSON.parse(readFileSync(FILE, "utf8"));
const problems = judge(record, { exact });

const count = Object.values(record.baseline?.binaries ?? {}).reduce((n, l) => n + l.run.length + l.ignored.length, 0);
console.log(`baseline: ${count} v0.4.8 test names checked${exact ? ", exactly" : ""}`);
for (const problem of problems) console.error(`  ${problem}`);
process.exit(problems.length === 0 ? 0 : 1);
