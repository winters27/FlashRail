/**
 * Records the keystroke fixtures the key table's adapter is tested on: the real-window cases
 * `launcher::record_keystrokes` (the US layout) and `launcher::record_german_keystrokes` (the
 * German layout), each loaded for its run unless the session holds it and unloaded after, press
 * each key into a real launcher and write what Windows and GPUI gave for it to
 * `crates/flashrail-core/tests/fixtures/keystrokes/en-US.json` and `de-DE.json`, with the hash of
 * `vendor/gpui.json` they were taken with. Run by hand when GPUI or the keys change, never by
 * `verify` (which checks the committed files instead). Needs a desktop session.
 *
 * Run: npm run fixtures:keystrokes
 */
import { spawnSync } from "node:child_process";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const fixtures = join(root, "crates", "flashrail-core", "tests", "fixtures", "keystrokes");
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
      env: { ...process.env, FLASHRAIL_REAL_WINDOW: "1", FLASHRAIL_KEYSTROKES_OUT: join(fixtures, file) },
    },
  );
  if (r.status !== 0) process.exit(r.status ?? 1);
}
