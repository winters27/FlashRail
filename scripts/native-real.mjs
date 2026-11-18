/**
 * Runs the real-window suite (`crates/sill-native/tests/real_window`) for real.
 *
 * `cargo test` runs that target too, where it prints a skip line and passes, so it is compiled by
 * every `verify`. This sets `SILL_REAL_WINDOW=1` for it and fails if the suite still
 * skipped, so a variable that never reached it cannot pass as a run, and if it ran no cases,
 * which proves nothing. Needs a desktop session: never on CI.
 *
 * Run: npm run verify:native-real
 */
import { spawnSync } from "node:child_process";
import { resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const r = spawnSync("cargo", ["test", "--workspace", "--locked", "--all-features", "--test", "real_window"], {
  cwd: root,
  encoding: "utf8",
  maxBuffer: 1 << 28,
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, SILL_REAL_WINDOW: "1" },
});
process.stdout.write(r.stdout ?? "");
if (r.status !== 0) {
  console.error(`native-real: cargo exited ${r.status}`);
  process.exit(r.status ?? 1);
}
const ran = /real_window: (\d+) cases passed/.exec(r.stdout ?? "");
if (/real_window: skipped/.test(r.stdout) || !ran) {
  console.error("native-real: the suite did not run its cases (SILL_REAL_WINDOW did not reach it)");
  process.exit(1);
}
if (Number(ran[1]) === 0) {
  console.error("native-real: the suite ran no cases, so it proved nothing");
  process.exit(1);
}
console.log("native-real: passed");
