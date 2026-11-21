/**
 * Every command body and service the brain still reaches through Tauri, and
 * proof that each one converted since then is run by a test that passed.
 *
 * The brain arrived in `crates/flashrail-core` with its `#[tauri::command]` bodies
 * unchanged. Each becomes a core service function the native presenter calls,
 * and a body that is converted but never run answers "not ready" until the
 * window that uses it is drawn natively, long after anybody remembers
 * converting it. So the list of what has to be converted was written once,
 * when the brain moved, and every name that has left it since must be the
 * subject of a test that passed.
 *
 * Two kinds of entry, both found by reading the source:
 *
 * - a command: a function carrying `#[tauri::command]`;
 * - a service: any other function whose body looks state up by type
 *   (`.state::<`, `.try_state::<` or `.state()`), which becomes a field of
 *   `Core`.
 *
 * An entry is converted when the same `module::name` no longer has that
 * shape. A converted entry needs a passed test whose name holds
 * `calls::<module>::<name>` as whole path segments (`calls::a::b` or
 * `calls::a::b::case`, never `calls::a::b_c`), or a line in `deleted` saying why the body went
 * rather than moved.
 *
 *   node scripts/command-bodies.mjs --write   once, when the list is made
 *   node scripts/command-bodies.mjs           every verify: checks it
 */
import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join, relative, sep } from "node:path";
import { spawnSync } from "node:child_process";

const ROOT = "crates/flashrail-core/src";
const LIST = "scripts/command-bodies.json";

/** Fewer than this many commands read means the reader is broken, not the code. */
const FLOOR = 200;

const COMMAND = /#\[tauri::command/;
const HEADER = /^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+)?(?:async\s+)?(?:unsafe\s+)?(?:extern\s+"[^"]*"\s+)?fn\s+([A-Za-z_][A-Za-z0-9_]*)/;
const LOOKUP = /\.state::<|\.try_state::<|\.state\(\)/;

function* rust(dir) {
  for (const name of readdirSync(dir)) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) yield* rust(path);
    else if (name.endsWith(".rs")) yield path;
  }
}

/**
 * `crates/flashrail-core/src/commands/ai.rs` is `commands::ai`; a `mod.rs` names
 * its folder; the crate root (`lib.rs`) and `bin/` have no module prefix.
 */
function moduleOf(file) {
  const parts = relative(ROOT, file).split(sep);
  const last = parts.pop().replace(/\.rs$/, "");
  if (last !== "mod" && !(parts.length === 0 && last === "lib")) parts.push(last);
  return parts.join("::");
}

/** The key an entry is listed and tested under: `module::name`, or `name` at the crate root. */
function keyOf(module, name) {
  return module ? `${module}::${name}` : name;
}

/**
 * The inventory as the source stands now.
 *
 * A function's body is taken as everything from its header to the next
 * function header, which over-reaches into whatever follows it in the file.
 * That can only add a service, never hide one, and an over-read service that
 * later "converts" is caught here as a name with no test, loudly.
 */
export function inventory() {
  const commands = {};
  const services = {};

  for (const file of rust(ROOT)) {
    const where = file.split(sep).join("/");
    const module = moduleOf(file);
    const lines = readFileSync(file, "utf8").split("\n");

    let pending = false;
    let open = null;

    const close = () => {
      if (open && !open.command && open.looks) {
        services[keyOf(module, open.name)] = `${where}:${open.line}`;
      }
      open = null;
    };

    lines.forEach((line, at) => {
      if (/^\s*(\/\/|\*|\/\*)/.test(line)) return;
      if (COMMAND.test(line)) {
        pending = true;
        return;
      }

      const header = HEADER.exec(line);
      if (header) {
        close();
        open = { name: header[1], line: at + 1, command: pending, looks: false };
        if (pending) commands[keyOf(module, header[1])] = `${where}:${at + 1}`;
        pending = false;
        if (LOOKUP.test(line)) open.looks = true;
        return;
      }

      if (open && LOOKUP.test(line)) open.looks = true;
    });

    close();
  }

  return { commands, services };
}

/**
 * What has to be true, as a function of three inputs, so it can be tested
 * without a source tree or a cargo run.
 */
export function judge(listed, now, passed) {
  const problems = [];
  const converted = [];

  for (const kind of ["commands", "services"]) {
    for (const [name, where] of Object.entries(listed[kind])) {
      if (name in now[kind]) continue;
      if (name in (listed.deleted ?? {})) continue;
      converted.push(name);
      // Whole path segments only: a test of `a::gone_all` is not a test of `a::gone`.
      const named = new RegExp(`(^|::)calls::${name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}(::|$)`);
      if (!passed.some((test) => named.test(test))) {
        problems.push(
          `${name} (${where}) is no longer a ${kind === "commands" ? "#[tauri::command]" : "state lookup"} ` +
            `and no passed test is named calls::${name}, so the converted body is never run`,
        );
      }
    }

    for (const [name, where] of Object.entries(now[kind])) {
      if (name in listed[kind]) continue;
      problems.push(
        `${name} (${where}) is a ${kind === "commands" ? "command" : "service"} that is not in ${LIST}; ` +
          "the inventory is written once, so a new one is added there by hand with its file:line",
      );
    }
  }

  for (const [name, why] of Object.entries(listed.deleted ?? {})) {
    if (typeof why !== "string" || why.trim() === "") {
      problems.push(`${name} is in "deleted" with no reason`);
    }
  }

  return { problems, converted };
}

/** The names of the tests that passed, from one filtered cargo run. */
function passedCalls() {
  const run = spawnSync(
    "cargo",
    ["test", "--workspace", "--locked", "--all-features", "--", "calls::"],
    { encoding: "utf8", shell: false, maxBuffer: 1 << 28 },
  );
  if (run.status !== 0) {
    console.error(run.stdout, run.stderr);
    throw new Error(`cargo test -- calls:: exited ${run.status}`);
  }
  return [...run.stdout.matchAll(/^test (\S+) \.\.\. ok\r?$/gm)].map((m) => m[1]);
}

/** The judge refuses what it exists to refuse. */
function selfTest() {
  const listed = { commands: { "a::gone": "x:1", "a::kept": "x:2" }, services: {}, deleted: {} };
  const now = { commands: { "a::kept": "x:2" }, services: {} };

  const without = judge(listed, now, []);
  const withCase = judge(listed, now, ["calls::a::gone::answers_like_v048"]);
  const exact = judge(listed, now, ["calls::a::gone"]);
  const longer = judge(listed, now, ["calls::a::gone_all::answers_like_v048"]);

  if (without.problems.length !== 1) {
    return "a converted name with no passing case was not refused";
  }
  if (withCase.problems.length !== 0 || exact.problems.length !== 0) {
    return "a converted name with a passing case was refused";
  }
  if (longer.problems.length !== 1) {
    return "a converted name was accepted on a test of a longer name";
  }
  return null;
}

const self = selfTest();
if (self) {
  console.error(`command-bodies self-test: ${self}`);
  process.exit(1);
}

const now = inventory();
const commandCount = Object.keys(now.commands).length;

if (process.argv.includes("--write")) {
  if (existsSync(LIST)) {
    console.error(`${LIST} exists; it is written once and then kept by hand`);
    process.exit(1);
  }
  if (commandCount < FLOOR) {
    console.error(`only ${commandCount} commands read, under the floor of ${FLOOR}`);
    process.exit(1);
  }
  const sorted = (o) => Object.fromEntries(Object.entries(o).sort(([a], [b]) => a.localeCompare(b)));
  writeFileSync(
    LIST,
    JSON.stringify({ commands: sorted(now.commands), services: sorted(now.services), deleted: {} }, null, 2) + "\n",
  );
  console.log(`${LIST}: ${commandCount} commands, ${Object.keys(now.services).length} services`);
  process.exit(0);
}

const listed = JSON.parse(readFileSync(LIST, "utf8"));
const listedCount = Object.keys(listed.commands).length;

if (listedCount < FLOOR) {
  console.error(`${LIST} lists ${listedCount} commands, under the floor of ${FLOOR}, so it is checking nothing`);
  process.exit(1);
}

const first = judge(listed, now, []);
const result = first.converted.length === 0 ? first : judge(listed, now, passedCalls());

console.log(
  `command bodies: ${listedCount} commands and ${Object.keys(listed.services).length} services listed, ` +
    `${result.converted.length} converted`,
);

for (const problem of result.problems) console.error(`  ${problem}`);
process.exit(result.problems.length === 0 ? 0 : 1);
