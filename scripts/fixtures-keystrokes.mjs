/**
 * Records the keystroke fixtures the key table's adapter is tested on: the real-window cases
 * `launcher::record_keystrokes` (the US layout, the session's own) and
 * `launcher::record_german_keystrokes` (the German layout, loaded for its run and unloaded
 * after) press each key into a real launcher and write what Windows and GPUI gave for it to
 * `crates/sill-core/tests/fixtures/keystrokes/en-US.json` and `de-DE.json`, with the hash of
 * `vendor/gpui.json` they were taken with. Run by hand when GPUI or the keys change, never by
 * `verify` (which checks the committed files instead). Needs a desktop session whose own layout
 * is the US one.
 *
 * Run: npm run fixtures:keystrokes
 */
import { spawnSync } from "node:child_process";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const fixtures = join(root, "crates", "sill-core", "tests", "fixtures", "keystrokes");
for (const [name, file] of [
  ["launcher::record_keystrokes", "en-US.json"],
  ["launcher::record_german_keystrokes", "de-DE.json"],
]) {
  const r = spawnSync(
    "cargo",
    ["test", "--workspace", "--locked", "--all-features", "--test", "real_window", "--", name, "--exact"],
    {
      cwd: root,
      stdio: ["ignore", "inherit", "inherit"],
      env: { ...process.env, SILL_REAL_WINDOW: "1", SILL_KEYSTROKES_OUT: join(fixtures, file) },
    },
  );
  if (r.status !== 0) process.exit(r.status ?? 1);
}
