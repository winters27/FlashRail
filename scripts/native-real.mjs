/**
 * Runs the real-window suite (`crates/flashrail-native/tests/real_window`) for real.
 *
 * `cargo test` runs that target too, where it prints a skip line and passes, so it is compiled by
 * every `verify`. This sets `FLASHRAIL_REAL_WINDOW=1` for it and fails if the suite still
 * skipped, so a variable that never reached it cannot pass as a run, and if it ran no cases,
 * which proves nothing. Needs a desktop session: never on CI.
 *
 * Run: npm run verify:native-real
 */
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
// The launch cases start the supervisor beside the app, which `--test real_window` alone does not
// build (it is another package's program). Built by a `cargo test` of the same packages and
// features, so both programs link the same build of the supervisor's library and carry one build
// id: a `cargo build` resolves other features (no dev-dependencies), builds the library again, and
// the app then refuses the supervisor's `Hello` as another build's.
const built = spawnSync("cargo", ["test", "--workspace", "--locked", "--all-features", "--test", "lifecycle", "--no-run"], {
  cwd: root,
  stdio: ["ignore", "inherit", "inherit"],
});
if (built.status !== 0) {
  console.error(`native-real: building the supervisor exited ${built.status}`);
  process.exit(built.status ?? 1);
}
// A keyboard layout a killed run loaded for itself stays in the session until it is unloaded:
// the suite's executable unloads each one its marker notes, before the suite and after it,
// whatever the suite came to.
function restoreLayouts(when) {
  const restored = spawnSync(
    "cargo",
    ["test", "--workspace", "--locked", "--all-features", "--test", "real_window", "--", "--layouts-restore"],
    { cwd: root, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] },
  );
  process.stdout.write(restored.stdout ?? "");
  if (restored.status !== 0) {
    console.error(`native-real: restoring the keyboard layouts ${when} exited ${restored.status}`);
  }
  return restored.status === 0;
}
if (!restoreLayouts("before the suite")) {
  process.exit(1);
}
// `--long`: only the long runs (`a_long_run_of_...`), which every other run reports as not run.
const long = process.argv.includes("--long");
let r;
let restoredAfter = false;
try {
  const cases = long ? ["--", "a_long_run_of_"] : [];
  r = spawnSync("cargo", ["test", "--workspace", "--locked", "--all-features", "--test", "real_window", ...cases], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 1 << 28,
    stdio: ["ignore", "pipe", "inherit"],
    env: { ...process.env, FLASHRAIL_REAL_WINDOW: "1", ...(long ? { FLASHRAIL_LONG_RUNS: "1" } : {}) },
  });
} finally {
  restoredAfter = restoreLayouts("after the suite");
}
process.stdout.write(r.stdout ?? "");
if (r.status !== 0) {
  console.error(`native-real: cargo exited ${r.status}`);
  process.exit(r.status ?? 1);
}
const ran = /real_window: (\d+) cases passed/.exec(r.stdout ?? "");
if (/real_window: skipped/.test(r.stdout) || !ran) {
  console.error("native-real: the suite did not run its cases (FLASHRAIL_REAL_WINDOW did not reach it)");
  process.exit(1);
}
if (Number(ran[1]) === 0) {
  console.error("native-real: the suite ran no cases, so it proved nothing");
  process.exit(1);
}
if (!restoredAfter) {
  process.exit(1);
}
// `--long` also runs the supervisor at its real thresholds (60 s and 10 minutes, D136): about four
// minutes on the fake app, which every `verify` lists as ignored.
if (long) {
  const values = spawnSync(
    "cargo",
    [
      "test",
      "--workspace",
      "--locked",
      "--all-features",
      "--test",
      "lifecycle",
      "--",
      "--ignored",
      "--exact",
      "at_the_real_thresholds_a_crash_inside_the_minute_stops_and_the_third_after_it_is_refused",
    ],
    { cwd: root, encoding: "utf8", maxBuffer: 1 << 26, stdio: ["ignore", "pipe", "inherit"] },
  );
  process.stdout.write(values.stdout ?? "");
  if (values.status !== 0) {
    console.error(`native-real: the real thresholds' run exited ${values.status}`);
    process.exit(values.status ?? 1);
  }
  if (!/test result: ok\. 1 passed/.test(values.stdout ?? "")) {
    console.error("native-real: the real thresholds' run did not run its case");
    process.exit(1);
  }
}
// A case that needs what this machine lacks (the Japanese IME) says so and is not counted as
// passed; its reason is repeated here, so a run that skipped it cannot read as having proved it.
const notRun = [...(r.stdout ?? "").matchAll(/real_window: (\S+) NOT RUN: (.*)/g)];
for (const [, name, why] of notRun) {
  console.log(`native-real: NOT RUN ${name}: ${why}`);
}
console.log(notRun.length ? `native-real: passed, ${notRun.length} not run` : "native-real: passed");
