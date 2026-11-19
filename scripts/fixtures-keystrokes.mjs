/**
 * Records the keystroke fixtures the key table's adapter is tested on: the real-window case
 * `launcher::record_keystrokes` presses each key into a real launcher and writes what Windows and
 * GPUI gave for it to `crates/sill-core/tests/fixtures/keystrokes/en-US.json`, with the hash of
 * `vendor/gpui.json` it was taken with. Run by hand on the US layout when GPUI or the keys
 * change, never by `verify` (which checks the committed file instead). Needs a desktop session.
 *
 * Run: npm run fixtures:keystrokes
 */
import { spawnSync } from "node:child_process";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const out = join(root, "crates", "sill-core", "tests", "fixtures", "keystrokes", "en-US.json");
const r = spawnSync(
  "cargo",
  ["test", "--workspace", "--locked", "--all-features", "--test", "real_window", "--", "launcher::record_keystrokes", "--exact"],
  {
    cwd: root,
    stdio: ["ignore", "inherit", "inherit"],
    env: { ...process.env, SILL_REAL_WINDOW: "1", SILL_KEYSTROKES_OUT: out },
  },
);
process.exit(r.status ?? 1);
