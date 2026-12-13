/**
 * The brain's own rules, run by `verify:source`: how processes and threads start.
 *
 * A helper's pipe ends are inheritable for the moment its process is created.
 * A second process created in that moment without a handle list would
 * inherit them, and the helper's output would never reach its end while that
 * program ran. So every start in `flashrail-core` and `flashrail-native` goes through
 * the two functions in `crates/flashrail-core/src/helper.rs`, which share one
 * lock: `spawn_helper` (the only `CreateProcessW`) and `spawn_person` (the
 * only `Command::new`, tests included). The supervisor cannot depend on the
 * brain, so its own process starts are listed by file in
 * `scripts/launches.json` with the reason each is safe.
 *
 * Every thread the brain starts goes through its thread register, so a quit
 * can say what was still running: no `std::thread::spawn` or
 * `thread::Builder` in `crates/flashrail-core/src` outside `threads.rs`.
 *
 * Sites that move to these functions with their own module are listed in
 * `PENDING` with their exact count, so a new site in a listed file fails as
 * surely as one anywhere else, and the list empties as each module converts.
 *
 * Every event the brain publishes is a change, listed in `scripts/events.json`.
 *
 * Each rule is a function over text, handed its planted fault by `selfTests`.
 */
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const THIS = "scripts/core-rules.mjs";
export const LAUNCHES = "scripts/launches.json";
export const CRATE_SPAWNS = "scripts/crate-spawns.json";
export const EVENTS = "scripts/events.json";
const HELPER = "crates/flashrail-core/src/helper.rs";
const THREADS = "crates/flashrail-core/src/threads.rs";

const lineOf = (text, at) => text.slice(0, at).split("\n").length;
const problem = (file, line, what) => ({ file, line, what });
const readText = (path) => readFileSync(join(root, path), "utf8").replace(/\r\n/g, "\n");

/** Every `.rs` file under a folder, skipping build output. */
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

/**
 * Rust comments and the insides of string literals blanked to spaces, so offsets
 * still land and prose is not code.
 *
 * Scanned rather than matched with patterns: a `/*` inside a line comment, a
 * `"` inside a character literal and a raw string's own quotes all fool a
 * pattern, and each one turns a stretch of real code into blanks.
 */
export function code(text) {
  const out = text.split("");
  const blank = (from, to) => {
    for (let k = from; k < to; k += 1) if (out[k] !== "\n") out[k] = " ";
  };
  let i = 0;
  while (i < text.length) {
    const c = text[i];
    const next = text[i + 1];
    if (c === "/" && next === "/") {
      const end = text.indexOf("\n", i);
      const stop = end === -1 ? text.length : end;
      blank(i, stop);
      i = stop;
    } else if (c === "/" && next === "*") {
      let depth = 1;
      let k = i + 2;
      while (k < text.length && depth > 0) {
        if (text[k] === "/" && text[k + 1] === "*") {
          depth += 1;
          k += 2;
        } else if (text[k] === "*" && text[k + 1] === "/") {
          depth -= 1;
          k += 2;
        } else k += 1;
      }
      blank(i, k);
      i = k;
    } else if (c === "r" && (next === '"' || next === "#") && !/[A-Za-z0-9_]/.test(text[i - 1] ?? "")) {
      let hashes = 0;
      let k = i + 1;
      while (text[k] === "#") {
        hashes += 1;
        k += 1;
      }
      if (text[k] !== '"') {
        i += 1;
        continue;
      }
      const close = `"${"#".repeat(hashes)}`;
      const end = text.indexOf(close, k + 1);
      const stop = end === -1 ? text.length : end;
      blank(k + 1, stop);
      i = stop + close.length;
    } else if (c === '"') {
      let k = i + 1;
      while (k < text.length && text[k] !== '"') k += text[k] === "\\" ? 2 : 1;
      blank(i + 1, k);
      i = k + 1;
    } else if (c === "'" && (text[i + 2] === "'" || (next === "\\" && /^'\\(.|x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\})'/.test(text.slice(i, i + 12))))) {
      // A character literal; a lifetime has no closing quote.
      const end = text.indexOf("'", i + 2 + (next === "\\" ? 1 : 0));
      blank(i + 1, end);
      i = end + 1;
    } else {
      i += 1;
    }
  }
  return out.join("");
}


/**
 * Every `#[cfg(test)]` (or `#[cfg(all(test, ...))]`) item blanked to spaces, and the rest of the file kept:
 * the attribute, any attributes after it, and the item to its `;` (`mod
 * suite;`) or to the brace that closes its first `{`. Braces, brackets and
 * semicolons are read outside strings and comments, from `code`.
 *
 * Item by item, never "everything after the first marker": `lib.rs` declares
 * `#[cfg(test)] mod suite;` near its top, and the real code follows it.
 */
export function withoutTestItems(text) {
  const lexed = code(text);
  const out = text.split("");
  const attribute = /#\[cfg\(\s*(?:all\(\s*)?test\b[^\]]*\]/g;
  for (let hit = attribute.exec(lexed); hit; hit = attribute.exec(lexed)) {
    let end = lexed.length;
    let depth = 0;
    for (let k = hit.index + hit[0].length; k < lexed.length; k += 1) {
      const c = lexed[k];
      if (c === "(" || c === "[") depth += 1;
      else if (c === ")" || c === "]") depth -= 1;
      else if (c === ";" && depth === 0) {
        end = k + 1;
        break;
      } else if (c === "{" && depth === 0) {
        let braces = 0;
        for (; k < lexed.length; k += 1) {
          if (lexed[k] === "{") braces += 1;
          else if (lexed[k] === "}" && --braces === 0) break;
        }
        end = Math.min(k + 1, lexed.length);
        break;
      }
    }
    for (let k = hit.index; k < end; k += 1) if (out[k] !== "\n") out[k] = " ";
    attribute.lastIndex = Math.max(attribute.lastIndex, end);
  }
  return out.join("");
}

/** The span of `fn name`'s body, by brace count from its first `{`, or null. */
export function fnBody(text, name) {
  const start = text.search(new RegExp(`\\bfn\\s+${name}\\b`));
  if (start === -1) return null;
  const open = text.indexOf("{", start);
  if (open === -1) return null;
  let depth = 0;
  for (let i = open; i < text.length; i += 1) {
    if (text[i] === "{") depth += 1;
    else if (text[i] === "}") {
      depth -= 1;
      if (depth === 0) return [open, i];
    }
  }
  return null;
}

/** The scans' minimum file counts, so a walk pointed at the wrong folder fails. */
export const MIN_FILES = {
  "crates/flashrail-core/src": 200,
  "crates/flashrail-core/tests": 10,
};

/**
 * Sites converted with their module, each `{ file, rule, count }`, `rule`
 * one of `command` (a `Command::new`) or `thread` (a thread started outside
 * the register). The count is exact.
 */
export const PENDING = [];

/**
 * The places allowed to start a call a quit does not wait for, through
 * `threads::abandonable`, each `{ file, count, call }`. Only a call nothing can
 * wake belongs here: anything a stop can reach runs on a registered thread.
 */
export const ABANDONABLE = [
  { file: "crates/flashrail-core/src/actions/mod.rs", count: 1, call: "a press of a control in somebody else's window over UI Automation, which waits on a program that has stopped answering; the press's own thread invokes nothing past its deadline" },
  { file: "crates/flashrail-core/src/ai/mcp/link.rs", count: 1, call: "the MCP bridge's read of its standard input, which returns only when the client writes or closes it; the bridge is a process of its own with no core" },
  { file: "crates/flashrail-core/src/catalog.rs", count: 1, call: "is_dir on a network root, which waits for SMB to give up" },
  { file: "crates/flashrail-core/src/core.rs", count: 1, call: "what a question owes at the quit (a display mode set back, ChangeDisplaySettingsExW), which nothing can cancel; the shutdown waits for it only within its bound" },
  { file: "crates/flashrail-core/src/gecko_sessions.rs", count: 1, call: "a share's server's time of day (NetRemoteTOD), which waits for the server service's RPC to give up on a server that answers SMB but not it; the read waits at most 500 ms for it" },
  { file: "crates/flashrail-core/src/explorer.rs", count: 1, call: "a COM read of the Explorer window in front, which waits on Explorer while it is stuck" },
  { file: "crates/flashrail-core/src/reads.rs", count: 1, call: "a read of somebody's folder or file (Tab's completion, the preview strip), one per path, which waits for SMB to give up on a share that does not answer; and of a browser window's tabs over UI Automation, one per window, which waits on a browser that has stopped answering" },
  { file: "crates/flashrail-core/src/system.rs", count: 1, call: "SetSuspendState, which returns when the machine wakes" },
  { file: "crates/flashrail-native/src/ui/dialog.rs", count: 1, call: "one of Windows' pickers, which returns when the person answers it" },
];

const ABANDON = /\babandonable\s*\(/g;

/** Every abandonable call in the brain's and the app's code is at a listed place, as many times as listed. */
export function abandonRules(files, allowed = ABANDONABLE) {
  const found = [];
  const listed = new Map(allowed.map((one) => [one.file, one.count]));
  for (const { path, text } of files) {
    if (path === THREADS || !/^crates\/flashrail-(core|native)\/src\//.test(path)) continue;
    const lexed = code(withoutTestItems(text));
    for (const hit of lexed.matchAll(/\babandonable\s+as\b/g)) {
      found.push(problem(path, lineOf(text, hit.index), "renames abandonable on import, which hides its calls from this rule"));
    }
    const hits = [...lexed.matchAll(ABANDON)];
    const want = listed.get(path) ?? 0;
    if (hits.length !== want) {
      found.push(
        problem(
          path,
          hits[0] ? lineOf(text, hits[0].index) : null,
          `starts ${hits.length} abandonable call(s) where ${THIS}'s ABANDONABLE allows ${want}; only a call nothing can wake runs outside the register`,
        ),
      );
    }
  }
  const seen = new Set(files.map((one) => one.path));
  for (const one of allowed) {
    if (!seen.has(one.file)) found.push(problem(THIS, null, `ABANDONABLE names ${one.file}, which is not there`));
    if (!one.call) found.push(problem(THIS, null, `ABANDONABLE names ${one.file} without the call it guards`));
  }
  return found;
}

const COM = "crates/flashrail-core/src/com.rs";
const MAKES_COM = /\b(?:CoCreateInstance|CoCreateInstanceEx|CoCreateInstanceFromApp|CoGetClassObject)\b/g;

/**
 * Every COM object the brain and the app make goes through `com::create`,
 * which refuses on the UI thread: the three calls that make one are named
 * nowhere but `com.rs`, in code, tests included, so a caller cannot reach COM
 * around the refusal whatever thread it later runs on.
 */
export function comRules(files) {
  const found = [];
  for (const { path, text } of files) {
    if (path === COM || !/^crates\/flashrail-(core|native)\//.test(path)) continue;
    for (const hit of code(text).matchAll(MAKES_COM)) {
      found.push(
        problem(
          path,
          lineOf(text, hit.index),
          `names ${hit[0]}, which only ${COM} may; make the object with crate::com::create, which refuses on the UI thread`,
        ),
      );
    }
  }
  return found;
}

const UIA = "crates/flashrail-core/src/uia.rs";
const MAKES_UIA = /\bCUIAutomation8?\b/g;

/**
 * Every UI Automation client outside a test is made in `uia::client`, which sets its
 * connection and transaction timeouts: `CUIAutomation` and `CUIAutomation8` are named
 * nowhere else in the brain's and the app's code but an import, so no read, switch or press
 * can reach a browser with UI Automation's own 20 s a call.
 */
export function uiaClientRules(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!/^crates\/flashrail-(core|native)\/src\//.test(path)) continue;
    const lexed = code(withoutTestItems(text));
    const body = path === UIA ? fnBody(lexed, "client") : null;
    for (const hit of lexed.matchAll(MAKES_UIA)) {
      if (body && hit.index > body[0] && hit.index < body[1]) continue;
      const statement = lexed.lastIndexOf(";", hit.index);
      if (/^\s*(?:pub(?:\([^)]*\))?\s+)?use\b/.test(lexed.slice(statement + 1, hit.index))) continue;
      found.push(problem(path, lineOf(text, hit.index), `names ${hit[0]} outside uia::client; make the client with crate::uia::client, which sets its timeouts`));
    }
  }
  return found;
}

/**
 * The WinRT entry points, each `{ file, fn }`: every function that reaches a
 * WinRT object, and starts with `crate::com::winrt`'s refusal.
 */
export const WINRT_ENTRIES = [
  { file: "crates/flashrail-core/src/hello.rs", fn: "available" },
  { file: "crates/flashrail-core/src/hello.rs", fn: "verify" },
  { file: "crates/flashrail-core/src/images.rs", fn: "convert" },
  { file: "crates/flashrail-core/src/media.rs", fn: "now_playing" },
  { file: "crates/flashrail-core/src/media.rs", fn: "play_pause" },
  { file: "crates/flashrail-core/src/media.rs", fn: "next" },
  { file: "crates/flashrail-core/src/media.rs", fn: "previous" },
  { file: "crates/flashrail-core/src/media.rs", fn: "track" },
  { file: "crates/flashrail-core/src/ocr.rs", fn: "read_bgra" },
  { file: "crates/flashrail-core/src/ocr.rs", fn: "read_text_rgba" },
  { file: "crates/flashrail-core/src/ocr.rs", fn: "read_words" },
  { file: "crates/flashrail-core/src/radios.rs", fn: "radios" },
  { file: "crates/flashrail-core/src/radios.rs", fn: "set_radio" },
];

/**
 * The files that reach WinRT on the UI thread, each `{ file, paths }`: Windows' composition,
 * which works only on the thread of the window it draws into. Activating these types and setting
 * their properties is synchronous and in process; such a file names only the WinRT paths under
 * `paths` and never waits on an operation (`.get()`, `.join()`, `.await`, `IAsync`).
 */
export const WINRT_UI_THREAD = [
  {
    file: "crates/flashrail-native/src/ui/host_backdrop.rs",
    paths: ["UI::Composition", "UI::ViewManagement::UISettings", "System::DispatcherQueue"],
  },
];

const WINRT_PATH = /\bwindows::(?!Win32\b|core\b)([A-Z][A-Za-z0-9_]*)/g;
/** `use windows::{..}`: each item of the group is a path of its own. */
const WINDOWS_GROUP = /\buse\s+windows\s*::\s*\{/g;
/** `use windows as w;`, after which `w::Media::..` names WinRT under another name. */
const WINDOWS_RENAMED = /\buse\s+windows\s+as\b|\buse\s+windows\s*::\s*\{[^;]*\bself\s+as\b/g;

/** The top-level items of the brace group that opens at `open` in `text`. */
function groupItems(text, open) {
  const items = [];
  let depth = 0;
  let start = open + 1;
  for (let at = open; at < text.length; at += 1) {
    const c = text[at];
    if (c === "{") depth += 1;
    else if (c === "}") {
      depth -= 1;
      if (depth === 0) {
        items.push(text.slice(start, at));
        break;
      }
    } else if (c === "," && depth === 1) {
      items.push(text.slice(start, at));
      start = at + 1;
    }
  }
  return items.map((one) => one.trim()).filter(Boolean);
}
const WINRT_FULL_PATH = /\bwindows::((?!Win32\b|core\b)[A-Z][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*)/g;
const WINRT_WAIT = /\.get\s*\(\s*\)|\.join\s*\(\s*\)|\.await\b|\bIAsync[A-Za-z]*/g;
const WINRT_GUARD = /^\{\s*(?:if\s+)?(?:let\s+Err\s*\([^)]*\)\s*=\s*)?crate::com::winrt\s*\(/;

/**
 * WinRT runs only behind its entry points' refusal.
 *
 * Activating a WinRT object or waiting on one of its operations pumps the
 * calling thread's messages exactly as a COM wait does, so on the UI thread
 * it would dispatch the window's messages inside an update. A `windows::`
 * path outside `Win32` and `core` is named only in `com.rs` and the files of
 * the listed entry points, and each entry point has a body that starts with
 * `crate::com::winrt`; a stand-in for another system under the same name
 * reaches nothing and needs none. A sixth file reaching WinRT fails here.
 */
export function winrtRules(files, entries = WINRT_ENTRIES, onUiThread = WINRT_UI_THREAD) {
  const found = [];
  const holders = new Set(entries.map((one) => one.file));
  for (const { path, text } of files) {
    if (path === COM || !/^crates\/flashrail-(core|native)\/src\//.test(path)) continue;
    const lexed = code(withoutTestItems(text));
    const composition = onUiThread.find((one) => one.file === path);
    if (composition) {
      for (const hit of lexed.matchAll(WINRT_FULL_PATH)) {
        if (!composition.paths.some((allowed) => hit[1].startsWith(allowed))) {
          found.push(problem(path, lineOf(text, hit.index), `names windows::${hit[1]} on the UI thread, where only ${composition.paths.join(", ")} are named; anything else goes behind crate::com::winrt`));
        }
      }
      for (const hit of lexed.matchAll(WINDOWS_GROUP)) {
        found.push(problem(path, lineOf(text, hit.index), "imports a windows:: group on the UI thread, which hides its WinRT paths from this rule; import each path on its own line"));
      }
      for (const hit of lexed.matchAll(WINRT_WAIT)) {
        found.push(problem(path, lineOf(text, hit.index), `waits on a WinRT operation (${hit[0]}) on the UI thread, which pumps the window's messages inside an update`));
      }
      continue;
    }
    if (!holders.has(path)) {
      for (const hit of lexed.matchAll(WINRT_PATH)) {
        found.push(
          problem(
            path,
            lineOf(text, hit.index),
            `names windows::${hit[1]}, a WinRT path, outside ${COM} and the files of the WinRT entry points; list the entry point in ${THIS}'s WINRT_ENTRIES and start it with crate::com::winrt`,
          ),
        );
      }
      for (const hit of lexed.matchAll(WINDOWS_GROUP)) {
        const open = hit.index + hit[0].length - 1;
        for (const item of groupItems(lexed, open)) {
          const first = item.match(/^[A-Za-z_]\w*/)?.[0];
          if (first && first !== "Win32" && first !== "core") {
            found.push(problem(path, lineOf(text, hit.index), `imports windows::{${first}..}, a path outside Win32 and core, in a group, which reaches WinRT outside ${COM} and the entry points' files`));
          }
        }
      }
      for (const hit of lexed.matchAll(WINDOWS_RENAMED)) {
        found.push(problem(path, lineOf(text, hit.index), "renames the windows crate on import, which hides a WinRT path from this rule"));
      }
      continue;
    }
    for (const entry of entries.filter((one) => one.file === path)) {
      const heads = [...lexed.matchAll(new RegExp(`\\bpub\\s+fn\\s+${entry.fn}\\b`, "g"))];
      if (heads.length === 0) {
        found.push(problem(path, null, `has no pub fn ${entry.fn}, which ${THIS}'s WINRT_ENTRIES names`));
        continue;
      }
      const guarded = heads.some((head) => {
        const open = lexed.indexOf("{", head.index);
        return open !== -1 && WINRT_GUARD.test(lexed.slice(open, open + 400));
      });
      if (!guarded) {
        found.push(
          problem(path, lineOf(text, heads[0].index), `pub fn ${entry.fn} reaches WinRT and does not start with crate::com::winrt, so it would run on the UI thread too`),
        );
      }
    }
  }
  return found;
}

/** Every file `WINRT_ENTRIES` names is there, so a moved file cannot leave its entries unread. */
export function winrtListed(present, entries = WINRT_ENTRIES, onUiThread = WINRT_UI_THREAD) {
  return [...new Set([...entries, ...onUiThread].map((one) => one.file))]
    .filter((file) => !present(file))
    .map((file) => problem(THIS, null, `WINRT_ENTRIES names ${file}, which is not there`));
}

const START = /\bCommand::new\s*\(/g;
const RENAMED = /\bprocess::(?:Command\s+as\b|\{[^}]*\bCommand\s+as\b)/g;
const CREATE = /\bCreateProcess(?:W|A|AsUserW|WithLogonW|WithTokenW)\b/g;
const SHELL = /\bShellExecute(?:Ex)?W\b/g;
const THREAD = /\bthread::spawn\b|\bthread::Builder\b|\bthread::scope\b|\bthread::\{[^}]*\b(?:spawn|Builder|scope)\b/g;
/** `use std::thread as t;` and `thread::{spawn as go}`: the thread functions under another name. */
const THREAD_RENAMED = /\bthread\s+as\b|\bthread::\{[^}]*\bas\b/g;
/** `type Run = std::process::Command;`, after which `Run::new` starts a process. */
const COMMAND_ALIAS = /\btype\s+[A-Za-z_]\w*\s*=\s*(?:[A-Za-z_]\w*\s*::\s*)*Command\b/g;

/**
 * The start rules over the brain's and the app's files, given as `{ path, text }`.
 *
 * `launches` is `scripts/launches.json`: `createProcess` and `shellExecute`
 * name the files allowed each call, with a count for the latter.
 */
export function startRules(files, launches, pending = PENDING) {
  const found = [];
  const createAllowed = new Set(launches.createProcess.map((one) => one.file));
  const shellAllowed = new Map(launches.shellExecute.map((one) => [one.file, one.count]));
  const pendingCount = (file, rule) => pending.find((one) => one.file === file && one.rule === rule)?.count;

  for (const { path, text } of files) {
    const body = code(text);

    const allowedSpan = path === HELPER ? fnBody(body, "spawn_person") : null;
    const starts = [...body.matchAll(START)].filter(
      (hit) => !(allowedSpan && hit.index > allowedSpan[0] && hit.index < allowedSpan[1]),
    );
    const owed = pendingCount(path, "command");
    if (owed !== undefined) {
      if (starts.length !== owed) {
        found.push(problem(path, null, `has ${starts.length} Command::new where the pending list says ${owed}; convert them to spawn_helper or spawn_person and lower the count`));
      }
    } else {
      for (const hit of starts) {
        found.push(problem(path, lineOf(text, hit.index), "starts a process with Command::new; use helper::spawn_helper for Flashrail's own helpers or helper::spawn_person for a launch, which share the spawn lock"));
      }
    }
    for (const hit of body.matchAll(RENAMED)) {
      found.push(problem(path, lineOf(text, hit.index), "renames Command on import, which hides it from this rule"));
    }
    for (const hit of body.matchAll(COMMAND_ALIAS)) {
      found.push(problem(path, lineOf(text, hit.index), "names Command through a type alias, which hides its starts from this rule"));
    }

    if (!createAllowed.has(path)) {
      for (const hit of body.matchAll(CREATE)) {
        found.push(problem(path, lineOf(text, hit.index), `calls ${hit[0]} outside the files ${LAUNCHES} allows; a helper starts through helper::spawn_helper`));
      }
    }

    const shells = [...body.matchAll(SHELL)];
    const allowedShells = shellAllowed.get(path) ?? 0;
    if (shells.length !== allowedShells) {
      found.push(problem(path, shells[0] ? lineOf(text, shells[0].index) : null, `names ShellExecute ${shells.length} time(s) where ${LAUNCHES} allows ${allowedShells}`));
    }

    if (path.startsWith("crates/flashrail-core/src/") && path !== THREADS && !path.startsWith("crates/flashrail-core/src/suite/")) {
      for (const hit of code(withoutTestItems(text)).matchAll(THREAD_RENAMED)) {
        found.push(problem(path, lineOf(text, hit.index), "renames the thread functions on import, which hides a thread start from this rule"));
      }
      const threads = [...code(withoutTestItems(text)).matchAll(THREAD)];
      const owedThreads = pendingCount(path, "thread");
      if (owedThreads !== undefined) {
        if (threads.length !== owedThreads) {
          found.push(problem(path, null, `starts ${threads.length} thread(s) outside the register where the pending list says ${owedThreads}; move them to Threads::spawn and lower the count`));
        }
      } else {
        for (const hit of threads) {
          found.push(problem(path, lineOf(text, hit.index), "starts a thread outside the register; use core.threads.spawn so a quit knows it is running"));
        }
      }
    }
  }

  const seen = new Set(files.map((one) => one.path));
  for (const one of pending) {
    if (!seen.has(one.file)) found.push(problem(THIS, null, `the pending list names ${one.file}, which is not there`));
  }
  return found;
}

const IMPL_EVENT = /\bimpl\s+(?:[A-Za-z_]\w*::)*Event\s+for\s+([A-Za-z_]\w*)\s*\{/g;
const EVENT_NAME = /\bconst\s+NAME\s*:\s*&\s*(?:'static\s+)?str\s*=\s*"([^"]*)"\s*;/;

/**
 * Every event the brain and the app declare is on `scripts/events.json`.
 *
 * Each `impl Event for` outside test code is listed with its type, its file
 * and its `NAME`, classed as a change; no two events share a name; none takes
 * the name of an intent, which is a Summon request or a core call and never
 * an event; and nothing listed has gone. The core test binary holds each
 * listed event's payload to its JSON golden.
 */
export function eventRules(files, list) {
  const found = [];
  const intents = new Set((list.intents ?? []).map((one) => one.name));
  const listed = new Map();
  const names = new Map();
  for (const one of list.events ?? []) {
    const key = `${one.file}#${one.type}`;
    if (one.class !== "change") {
      found.push(problem(EVENTS, null, `${one.type} is classed "${one.class}"; an event is a change, and an intent is a Summon request or a core call`));
    }
    if (intents.has(one.name)) found.push(problem(EVENTS, null, `${one.type} takes ${one.name}, an intent's name`));
    if (names.has(one.name)) found.push(problem(EVENTS, null, `${one.name} is listed for both ${names.get(one.name)} and ${one.type}`));
    names.set(one.name, one.type);
    listed.set(key, { ...one, seen: false });
  }
  for (const { path, text } of files) {
    if (!/^crates\/flashrail-(core|native)\/src\//.test(path)) continue;
    const kept = withoutTestItems(text);
    const body = code(kept);
    for (const hit of body.matchAll(IMPL_EVENT)) {
      const type = hit[1];
      const line = lineOf(text, hit.index);
      const open = hit.index + hit[0].length - 1;
      let close = body.length;
      for (let i = open, depth = 0; i < body.length; i += 1) {
        if (body[i] === "{") depth += 1;
        else if (body[i] === "}" && --depth === 0) {
          close = i;
          break;
        }
      }
      const name = kept.slice(open, close).match(EVENT_NAME)?.[1];
      const entry = listed.get(`${path}#${type}`);
      if (!entry) {
        found.push(problem(path, line, `declares the event ${type}, which ${EVENTS} does not list; list it as a change with its golden, or make it a Summon request or a core call if it asks for something`));
        continue;
      }
      if (entry.seen) found.push(problem(path, line, `declares ${type} as an event twice`));
      entry.seen = true;
      if (name !== entry.name) found.push(problem(path, line, `names ${type} ${name ?? "nothing"} where ${EVENTS} says ${entry.name}`));
    }
  }
  for (const entry of listed.values()) {
    if (!entry.seen) found.push(problem(EVENTS, null, `lists ${entry.type} in ${entry.file}, which declares no such event`));
  }
  return found;
}

/** A path into a Tauri or WebView2 crate, or a `use` or `extern crate` of one. */
const WEBVIEW_CRATE =
  /\b(?:tauri(?:_[a-z0-9_]+)?|tao|wry|webview2_com(?:_[a-z0-9_]+)?|webview2_core)\s*::|\b(?:use|extern\s+crate)\s+(?:tauri|tao|wry|webview2_com|webview2_core)\w*\s*(?:;|as\b)/g;

/**
 * The brain names no Tauri or WebView2 crate in its code.
 *
 * `deps-gate.mjs` keeps them out of its graph, so a use of one does not
 * compile; this also finds one the compiler never reads, behind a `cfg` that is
 * off on this machine.
 */
export function webviewCrates(files) {
  const found = [];
  for (const { path, text } of files) {
    for (const hit of code(text).matchAll(WEBVIEW_CRATE)) {
      found.push(problem(path, lineOf(text, hit.index), `names ${hit[0].trim()}, a Tauri or WebView2 crate; the brain has none`));
    }
  }
  return found;
}

/** The supervisor's starts: allowed only in the files `launches.json` lists for it. */
export function supervisorRules(files, launches) {
  const found = [];
  const allowed = new Set(launches.supervisor.map((one) => one.file));
  for (const { path, text } of files) {
    if (allowed.has(path)) continue;
    const body = code(text);
    for (const hit of [...body.matchAll(START), ...body.matchAll(CREATE)]) {
      found.push(problem(path, lineOf(text, hit.index), `starts a process outside the supervisor files ${LAUNCHES} lists`));
    }
  }
  return found;
}

/** Every listed file exists, so a stale entry cannot allow a call nobody makes. */
export function listedFiles(launches, exists) {
  const found = [];
  for (const group of ["createProcess", "shellExecute", "supervisor"]) {
    for (const one of launches[group]) {
      if (!exists(one.file)) found.push(problem(LAUNCHES, null, `${group} lists ${one.file}, which is not there`));
      if (!one.reason) found.push(problem(LAUNCHES, null, `${group} lists ${one.file} with no reason`));
    }
  }
  return found;
}

/** The rules over the real tree, and how many files each walk read. */
/**
 * A lock's packages, `name version source` sorted one per line: what changes when the graph does.
 * The workspace's own crates go by name alone, so a release's version bump is not a change.
 */
export function lockPackages(lockText) {
  const rows = [];
  let current = null;
  for (const raw of lockText.split(/\r?\n/)) {
    const line = raw.trim();
    if (line === "[[package]]") {
      current = {};
      rows.push(current);
    } else if (line.startsWith("[")) {
      current = null;
    } else if (current) {
      const field = line.match(/^(name|version|source) = "([^"]*)"$/);
      if (field) current[field[1]] = field[2];
    }
  }
  const version = (one) => (!one.source && one.name.startsWith("flashrail-") ? "" : one.version);
  return rows.map((one) => `${one.name} ${version(one)} ${one.source ?? ""}`).sort().join("\n");
}

/**
 * `scripts/crate-spawns.json` was read from the crates of one lock, and says so by the sha256 of
 * that lock's packages. A lock that adds, drops or moves a crate fails here until the record is
 * read again, so a spawning crate cannot enter without the record knowing.
 */
export function crateSpawnsCurrent(lockText, record) {
  const want = record?.read?.lockPackagesSha256;
  const now = createHash("sha256").update(lockPackages(lockText)).digest("hex");
  if (!want) return [problem(CRATE_SPAWNS, null, "has no read.lockPackagesSha256, so nothing says which lock it was read from")];
  if (want !== now) {
    return [
      problem(
        CRATE_SPAWNS,
        null,
        `was read from a lock whose packages hash to ${want.slice(0, 12)}, and Cargo.lock's hash to ${now.slice(0, 12)}: ` +
          `search the changed crates' sources as read.searched says, update the record, and set read.lockPackagesSha256 to ${now}`,
      ),
    ];
  }
  return [];
}

const FAKES = /\b(?:FakeStartup|FakeShell|FakePlatform)\b/g;
const BUILDS_CORE = /\bCore::build\s*\(/;
const REAL_START = /\bRealStartup\b/;

/**
 * The app runs on the real machine: its code, outside its tests, names none of
 * the brain's fakes, and a file of it that builds the core hands it the real
 * start. A core built on a `FakeStartup` would start without its keyboard
 * hook, its index or its startup link, and look fine doing it.
 */
export function appRules(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith("crates/flashrail-native/src/")) continue;
    const lexed = code(withoutTestItems(text));
    for (const hit of lexed.matchAll(FAKES)) {
      found.push(problem(path, lineOf(text, hit.index), `names ${hit[0]}, a test stand-in, in the app's own code`));
    }
    if (BUILDS_CORE.test(lexed) && !REAL_START.test(lexed)) {
      found.push(problem(path, lineOf(text, lexed.search(BUILDS_CORE)), "builds the core without naming RealStartup, so nothing says its start reaches the machine"));
    }
  }
  return found;
}

/** A call to the UI thread's panic guard, by any path to it: the sync form or the polled one. */
const GUARD_CALL = /^\s*(?:\{\s*)?(?:(?:crate|flashrail_native)\s*::\s*)?(?:ui\s*::\s*)?(?:guard\s*::\s*)?(guard|polled)\s*\(/;
/** The callbacks GPUI or Windows runs on the UI thread, each found by the call that hands one over. */
const CALLBACKS = /\b(?:cx|window)\s*\.\s*(subscribe|subscribe_in|observe|observe_in|spawn|spawn_in|on_next_frame|intercept_keystrokes|on_window_should_close|on_app_quit|processor|listener)\s*\(/g;
const RENDER = /\bimpl\s+Render\s+for\s+[A-Za-z_]\w*\s*\{\s*fn\s+render\s*\(/g;
const EXTERN_SYSTEM = /\bextern\s+"\s*"\s+fn\s+[A-Za-z_]\w*\s*\(/g;

/** From `from`, the closure handed over: whether it is async, and where its body starts. */
function closureBody(lexed, from) {
  const bar = lexed.indexOf("|", from);
  if (bar === -1) return null;
  const before = lexed.slice(from, bar);
  // The closure must be this call's argument: no other call opens before it.
  if (/[;{}]/.test(before)) return null;
  const end = lexed[bar + 1] === "|" ? bar + 1 : lexed.indexOf("|", bar + 1);
  if (end === -1) return null;
  // Past a return type, to the body's first character.
  let at = end + 1;
  const arrow = /^\s*->\s*[^{]*/.exec(lexed.slice(at));
  if (arrow) at += arrow[0].length;
  return { async: /\basync\b/.test(before), body: at };
}

/** From a function's parameter list at `open`, where its body starts. */
function fnBodyStart(lexed, open) {
  let depth = 0;
  for (let k = open; k < lexed.length; k += 1) {
    if (lexed[k] === "(") depth += 1;
    else if (lexed[k] === ")" && --depth === 0) {
      const brace = lexed.indexOf("{", k);
      return brace === -1 ? null : brace;
    }
  }
  return null;
}

/**
 * Every callback the app hands GPUI or Windows runs its body inside the UI thread's panic
 * guard (`ui::guard::guard`, or `guard::polled` for an async body, which guards every poll):
 * the first thing in the body is the guard. A panic outside it ends the app with 101 and runs
 * no shutdown, so a writer is cut mid-write and an acknowledged launch is replayed.
 */
export function guardRules(files) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith("crates/flashrail-native/src/") || path === "crates/flashrail-native/src/ui/guard.rs") continue;
    const lexed = code(withoutTestItems(text));
    for (const hit of lexed.matchAll(CALLBACKS)) {
      const closure = closureBody(lexed, hit.index + hit[0].length);
      if (!closure) continue;
      const guarded = GUARD_CALL.exec(lexed.slice(closure.body));
      if (!guarded) {
        found.push(problem(path, lineOf(text, hit.index), `a callback handed to ${hit[1]} does not begin with the UI thread's guard (ui::guard::guard, or guard::polled for an async body)`));
      } else if (closure.async && guarded[1] !== "polled") {
        found.push(problem(path, lineOf(text, hit.index), `an async callback handed to ${hit[1]} is guarded by the sync guard, which does not cover its later polls; use guard::polled`));
      }
    }
    for (const pattern of [RENDER, EXTERN_SYSTEM]) {
      for (const hit of lexed.matchAll(pattern)) {
        const start = fnBodyStart(lexed, hit.index + hit[0].length - 1);
        if (start === null) continue;
        if (!/^\{\s*(?:unsafe\s*\{\s*)?(?:(?:crate|flashrail_native)\s*::\s*)?(?:ui\s*::\s*)?(?:guard\s*::\s*)?guard\s*\(/.test(lexed.slice(start))) {
          found.push(problem(path, lineOf(text, hit.index), `${pattern === RENDER ? "a render" : "a window procedure"} does not begin with the UI thread's guard`));
        }
      }
    }
  }
  return found;
}

const ASYNC_FN = /\bpub\s+async\s+fn\s+([A-Za-z_]\w*)/g;
const USE_CORE = /\buse\s+flashrail_core\s*::([^;]*);/g;

/**
 * The names of the brain's public async functions, from its sources' code outside tests. The set
 * also carries, as `modules`, each name's modules (`commands::settings`), so a call by its whole
 * path is judged by the function it names rather than by a name another module shares.
 */
export function brainAsyncNames(files) {
  const names = new Set();
  names.modules = new Map();
  for (const { path, text } of files) {
    if (!path.startsWith("crates/flashrail-core/src/")) continue;
    const module = path
      .slice("crates/flashrail-core/src/".length)
      .replace(/\.rs$/, "")
      .replace(/\/(mod|lib)$/, "")
      .replace(/^(lib|main)$/, "")
      .split("/")
      .join("::");
    for (const hit of code(withoutTestItems(text)).matchAll(ASYNC_FN)) {
      names.add(hit[1]);
      if (!names.modules.has(hit[1])) names.modules.set(hit[1], new Set());
      names.modules.get(hit[1]).add(module);
    }
  }
  return names;
}

/** For each `(` in `text`, the index of the `(` that encloses it, or -1. */
function enclosingParens(text) {
  const parent = new Map();
  const open = [];
  for (let at = 0; at < text.length; at += 1) {
    const c = text[at];
    if (c === "(") {
      parent.set(at, open.length ? open[open.length - 1] : -1);
      open.push(at);
    } else if (c === ")") {
      open.pop();
    }
  }
  return parent;
}

/**
 * The app drives a brain future only through `Core::run` (or `Core::wait`).
 *
 * The brain's async functions need the core's runtime: its timers, its
 * blocking pool and its pipes exist only on its own threads, so one awaited on
 * GPUI's executor panics there. Every call in the app's code of a
 * `flashrail_core` async function, named by its path, imported by name, imported
 * under another name, or reached through an imported module, sits inside the
 * argument of a `.run(`, `.run_cancelling(` or `.wait(` call.
 */
export function brainFutureRules(files, asyncNames) {
  const found = [];
  for (const { path, text } of files) {
    if (!path.startsWith("crates/flashrail-native/src/")) continue;
    const lexed = code(withoutTestItems(text));
    // Names this file can call a brain function by, and modules it reached the brain through.
    const local = new Map();
    const modules = new Set();
    for (const use of lexed.matchAll(USE_CORE)) {
      const tree = use[1];
      for (const leaf of tree.matchAll(/\b([A-Za-z_]\w*)(?:\s+as\s+([A-Za-z_]\w*))?\s*(?=[,}]|$)/g)) {
        const [, name, alias] = leaf;
        if (asyncNames.has(name)) local.set(alias ?? name, name);
        else if (name !== "self" && /^[a-z]/.test(name)) modules.add(alias ?? name);
      }
    }
    const parents = enclosingParens(lexed);
    const call = /((?:\b[A-Za-z_]\w*\s*::\s*)*)\b([A-Za-z_]\w*)\s*\(/g;
    for (const hit of lexed.matchAll(call)) {
      const [, prefix, name] = hit;
      const segments = prefix.split("::").map((one) => one.trim()).filter(Boolean);
      // By its whole path: the module it names has an async function of that name.
      const module = segments.slice(1).join("::");
      const viaPath =
        segments[0] === "flashrail_core" &&
        asyncNames.has(name) &&
        (!asyncNames.modules || asyncNames.modules.get(name)?.has(module));
      const viaModule = segments.length > 0 && modules.has(segments[0]) && asyncNames.has(name);
      const viaImport = segments.length === 0 && local.has(name) && lexed[hit.index - 1] !== ".";
      if (!viaPath && !viaModule && !viaImport) continue;
      const paren = hit.index + hit[0].length - 1;
      let inside = false;
      for (let up = parents.get(paren); up !== undefined && up >= 0; up = parents.get(up)) {
        if (/(?:\.|::)\s*(?:run|run_cancelling|wait)\s*$/.test(lexed.slice(Math.max(0, up - 24), up))) {
          inside = true;
          break;
        }
      }
      if (!inside) {
        found.push(problem(path, lineOf(text, hit.index), `calls the brain's async ${local.get(name) ?? name} outside Core::run, so it would run on the presenter's executor without the core's runtime`));
      }
    }
  }
  return found;
}

export function coreProblems() {
  const found = [];
  const launches = JSON.parse(readText(LAUNCHES));
  const brain = [...walk("crates/flashrail-core/src"), ...walk("crates/flashrail-core/tests")];
  const app = [...walk("crates/flashrail-native/src"), ...walk("crates/flashrail-native/tests")];
  const supervisor = [...walk("crates/flashrail-supervisor/src"), ...walk("crates/flashrail-supervisor/tests")];
  const counts = {
    "crates/flashrail-core/src": brain.filter((p) => p.startsWith("crates/flashrail-core/src/")).length,
    "crates/flashrail-core/tests": brain.filter((p) => p.startsWith("crates/flashrail-core/tests/")).length,
  };
  for (const [dir, min] of Object.entries(MIN_FILES)) {
    if (counts[dir] < min) found.push(problem(dir, null, `the walk read ${counts[dir]} files here, fewer than its committed ${min}`));
  }
  found.push(...startRules([...brain, ...app].map((path) => ({ path, text: readText(path) })), launches));
  found.push(...webviewCrates(brain.map((path) => ({ path, text: readText(path) }))));
  found.push(...abandonRules([...brain, ...app].map((path) => ({ path, text: readText(path) }))));
  found.push(...comRules([...brain, ...app].map((path) => ({ path, text: readText(path) }))));
  found.push(...uiaClientRules([...brain, ...app].map((path) => ({ path, text: readText(path) }))));
  found.push(...winrtRules([...brain, ...app].map((path) => ({ path, text: readText(path) }))));
  found.push(...winrtListed((path) => existsSync(join(root, path))));
  found.push(...eventRules([...brain, ...app].map((path) => ({ path, text: readText(path) })), JSON.parse(readText(EVENTS))));
  found.push(...supervisorRules(supervisor.map((path) => ({ path, text: readText(path) })), launches));
  found.push(...appRules(app.map((path) => ({ path, text: readText(path) }))));
  found.push(...guardRules(app.map((path) => ({ path, text: readText(path) }))));
  const brainFiles = brain.map((path) => ({ path, text: readText(path) }));
  const asyncNames = brainAsyncNames(brainFiles);
  if (asyncNames.size < 100) found.push(problem(THIS, null, `found ${asyncNames.size} async functions in the brain, fewer than 100, so the walk is not reading them`));
  found.push(...brainFutureRules(app.map((path) => ({ path, text: readText(path) })), asyncNames));
  found.push(...listedFiles(launches, (path) => existsSync(join(root, path))));
  found.push(...crateSpawnsCurrent(readText("Cargo.lock"), JSON.parse(readText(CRATE_SPAWNS))));
  counts["crates/flashrail-native"] = app.length;
  counts["crates/flashrail-supervisor"] = supervisor.length;
  return { problems: found, counts };
}

/** Each rule handed the fault it exists for, and a clean case it must pass. */
export function selfTests() {
  const failed = [];
  let ran = 0;
  const expect = (name, problems, want) => {
    ran += 1;
    if (want && problems.length === 0) failed.push(problem(THIS, null, `self-test "${name}" planted its fault and the rule found nothing`));
    if (!want && problems.length !== 0) failed.push(problem(THIS, null, `self-test "${name}" is clean and the rule reported: ${problems.map((one) => one.what).join("; ")}`));
  };
  const launches = {
    createProcess: [{ file: HELPER, reason: "x" }],
    shellExecute: [{ file: "crates/flashrail-core/src/shell.rs", count: 1, reason: "x" }],
    supervisor: [{ file: "crates/flashrail-supervisor/src/spawn.rs", reason: "x" }],
  };
  const person = "pub fn spawn_person() { let c = std::process::Command::new(p); }\n";
  const rs = (path, text) => [{ path, text }];

  const lockA = '[[package]]\nname = "a"\nversion = "1.0.0"\n\n[[package]]\nname = "b"\nversion = "2.0.0"\n';
  const lockB = lockA.replace('"2.0.0"', '"2.1.0"');
  const readAt = (text) => ({ read: { lockPackagesSha256: createHash("sha256").update(lockPackages(text)).digest("hex") } });
  expect("crate spawns read from this lock", crateSpawnsCurrent(lockA, readAt(lockA)), false);
  expect("crate spawns read from this lock with CRLF", crateSpawnsCurrent(lockA.replace(/\n/g, "\r\n"), readAt(lockA)), false);
  expect("crate spawns read from another lock", crateSpawnsCurrent(lockB, readAt(lockA)), true);
  const own = `${lockA}\n[[package]]\nname = "flashrail-core"\nversion = "0.1.0"\n`;
  expect("crate spawns after a version bump", crateSpawnsCurrent(own.replace("0.1.0", "0.2.0"), readAt(own)), false);
  expect("crate spawns after a new crate of our own", crateSpawnsCurrent(own, readAt(lockA)), true);
  expect("crate spawns with no lock stamp", crateSpawnsCurrent(lockA, { read: {} }), true);

  expect("CoCreateInstance in com.rs", comRules(rs(COM, "unsafe { CoCreateInstance(class, None, context) }")), false);
  expect("CoCreateInstance elsewhere", comRules(rs("crates/flashrail-core/src/x.rs", "let a: IA = CoCreateInstance(&A, None, CLSCTX_ALL)?;")), true);
  expect("CoCreateInstanceEx elsewhere", comRules(rs("crates/flashrail-core/src/x.rs", "CoCreateInstanceEx(&A, None, CLSCTX_ALL, None, &mut r)?;")), true);
  expect("CoGetClassObject elsewhere", comRules(rs("crates/flashrail-native/src/x.rs", "CoGetClassObject(&A, CLSCTX_ALL, None)?;")), true);
  expect("CoCreateInstance imported elsewhere", comRules(rs("crates/flashrail-core/src/x.rs", "use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};")), true);
  expect("CoCreateInstance in a test", comRules(rs("crates/flashrail-core/tests/x.rs", "CoCreateInstance(&A, None, CLSCTX_ALL)")), true);
  const madeInClient = "use windows::Win32::UI::Accessibility::{CUIAutomation8, IUIAutomation2};\npub(crate) fn client(purpose: Use) -> R {\n    let c: IUIAutomation2 = crate::com::create(&CUIAutomation8, CLSCTX_ALL)?;\n}\n";
  expect("a UI Automation client made in uia::client", uiaClientRules(rs(UIA, madeInClient)), false);
  expect("a UI Automation client made beside uia::client", uiaClientRules(rs(UIA, madeInClient + "fn read() { let a: IUIAutomation = crate::com::create(&CUIAutomation, CLSCTX_ALL)?; }\n")), true);
  expect("a UI Automation client made in another file", uiaClientRules(rs("crates/flashrail-core/src/controls.rs", "use windows::Win32::UI::Accessibility::CUIAutomation8;\nfn press() { let a: IUIAutomation = crate::com::create(&CUIAutomation8, CLSCTX_ALL)?; }\n")), true);
  expect("a UI Automation client made in a test", uiaClientRules(rs(UIA, madeInClient + "#[cfg(test)]\nmod tests { fn t() { crate::com::create(&CUIAutomation, CLSCTX_ALL); } }\n")), false);
  expect("CoCreateInstance in a comment", comRules(rs("crates/flashrail-core/src/x.rs", "// made through CoCreateInstance\nfn f() {}")), false);
  const media = "crates/flashrail-core/src/media.rs";
  const entry = [{ file: media, fn: "now_playing" }];
  const guarded = "use windows::Media::Control::X;\npub fn now_playing() -> Option<u8> {\n    if crate::com::winrt(\"m\").is_err() { return None; }\n    None\n}\n";
  expect("a guarded WinRT entry point", winrtRules(rs(media, guarded), entry), false);
  expect("a WinRT entry point guarded by let Err", winrtRules(rs(media, "use windows::Media::X;\npub fn now_playing() -> V {\n    if let Err(e) = crate::com::winrt(\"m\") { return V::T(e); }\n}\n"), entry), false);
  expect("a WinRT entry point without the guard", winrtRules(rs(media, "use windows::Media::Control::X;\npub fn now_playing() -> Option<u8> {\n    let s = current()?;\n    None\n}\n"), entry), true);
  expect("a guard that is not first", winrtRules(rs(media, "pub fn now_playing() -> Option<u8> {\n    let s = current()?;\n    crate::com::winrt(\"m\").ok()?;\n    None\n}\n"), entry), true);
  expect("a listed entry point that is gone", winrtRules(rs(media, "pub fn other() {}\n"), entry), true);
  expect("WinRT in a sixth file", winrtRules(rs("crates/flashrail-core/src/x.rs", "use windows::Media::Ocr::OcrEngine;\n"), entry), true);
  expect("Win32 in any file", winrtRules(rs("crates/flashrail-core/src/x.rs", "use windows::Win32::Foundation::HWND;\nuse windows::core::GUID;\n"), entry), false);
  expect("WinRT in com.rs", winrtRules(rs(COM, "use windows::Foundation::IAsyncAction;\n"), entry), false);
  expect("a WinRT entry file that moved", winrtListed(() => false, entry), true);
  const drawn = "crates/flashrail-native/src/ui/glass.rs";
  const onUi = [{ file: drawn, paths: ["UI::Composition", "System::DispatcherQueue"] }];
  expect("composition named on the UI thread", winrtRules(rs(drawn, "use windows::UI::Composition::Compositor;\nuse windows::System::DispatcherQueueController;\nfn f() { let c = Compositor::new(); }\n"), entry, onUi), false);
  expect("another WinRT path on the UI thread", winrtRules(rs(drawn, "use windows::UI::Composition::Compositor;\nuse windows::Media::Ocr::OcrEngine;\n"), entry, onUi), true);
  expect("a WinRT wait on the UI thread", winrtRules(rs(drawn, "use windows::UI::Composition::Compositor;\nfn f() { let a = c.RequestCommitAsync()?.get()?; }\n"), entry, onUi), true);
  expect("a windows group on the UI thread", winrtRules(rs(drawn, "use windows::{UI::Composition::Compositor};\n"), entry, onUi), true);
  expect("a composition file that moved", winrtListed(() => false, [], onUi), true);
  expect("WinRT entry files all there", winrtListed(() => true, entry), false);
  expect("Command::new inside spawn_person", startRules(rs(HELPER, person), launches, []), false);
  expect("std Command::new elsewhere", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { std::process::Command::new(\"a\"); }"), launches, []), true);
  expect("tokio Command::new elsewhere", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { tokio::process::Command::new(\"a\"); }"), launches, []), true);
  expect("Command::new in a test", startRules(rs("crates/flashrail-core/tests/x.rs", "#[test] fn t() { Command::new(\"a\"); }"), launches, []), true);
  expect("Command::new in a cfg(test) module", startRules(rs("crates/flashrail-core/src/x.rs", "#[cfg(test)]\nmod tests { fn t() { Command::new(\"a\"); } }"), launches, []), true);
  expect("Command::new in flashrail-native", startRules(rs("crates/flashrail-native/src/x.rs", "fn f() { Command::new(\"a\"); }"), launches, []), true);
  expect("Command::new in a comment", startRules(rs("crates/flashrail-core/src/x.rs", "// Command::new(\"a\") was here\n"), launches, []), false);
  expect("Command::new in a string", startRules(rs("crates/flashrail-core/src/x.rs", 'const S: &str = "Command::new(a)";\n'), launches, []), false);
  expect("Command::new after a /* inside a line comment", startRules(rs("crates/flashrail-core/src/x.rs", "/// names `@esbuild/*` binaries\nfn f() { Command::new(a); }\n"), launches, []), true);
  expect("Command::new after a quote character", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { let q = '\"'; Command::new(a); }\n"), launches, []), true);
  expect("Command::new after a raw string", startRules(rs("crates/flashrail-core/src/x.rs", 'fn f() { let s = r#"a "quoted" b"#; Command::new(a); }\n'), launches, []), true);
  expect("Command renamed on import", startRules(rs("crates/flashrail-core/src/x.rs", "use std::process::Command as Run;\n"), launches, []), true);
  expect("Command renamed in a group", startRules(rs("crates/flashrail-core/src/x.rs", "use tokio::process::{Child, Command as Run};\n"), launches, []), true);
  expect("CreateProcessW outside helper.rs", startRules(rs("crates/flashrail-core/src/x.rs", "unsafe { CreateProcessW(a) }"), launches, []), true);
  expect("CreateProcessW in helper.rs", startRules(rs(HELPER, "unsafe { CreateProcessW(a) }"), launches, []), false);
  expect("ShellExecuteExW one past the count", startRules(rs("crates/flashrail-core/src/shell.rs", "ShellExecuteExW(a); ShellExecuteExW(b);"), launches, []), true);
  expect("ShellExecuteW in an unlisted file", startRules(rs("crates/flashrail-core/src/x.rs", "ShellExecuteW(a);"), launches, []), true);
  expect("pending count kept", startRules(rs("crates/flashrail-core/src/x.rs", "Command::new(a); Command::new(b);"), launches, [{ file: "crates/flashrail-core/src/x.rs", rule: "command", count: 2 }]), false);
  expect("pending count exceeded", startRules(rs("crates/flashrail-core/src/x.rs", "Command::new(a); Command::new(b);"), launches, [{ file: "crates/flashrail-core/src/x.rs", rule: "command", count: 1 }]), true);
  expect("pending file gone", startRules([], launches, [{ file: "crates/flashrail-core/src/x.rs", rule: "command", count: 1 }]), true);
  expect("thread::spawn outside the register", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { std::thread::spawn(|| {}); }"), launches, []), true);
  expect("thread::Builder outside the register", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { std::thread::Builder::new(); }"), launches, []), true);
  expect("thread::Builder in threads.rs", startRules(rs(THREADS, "fn f() { std::thread::Builder::new(); }"), launches, []), false);
  expect("thread::spawn in a unit test", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() {}\n#[cfg(test)]\nmod tests { fn t() { std::thread::spawn(|| {}); } }"), launches, []), false);
  expect("thread::Builder after a test-only item", startRules(rs("crates/flashrail-core/src/x.rs", "#[cfg(test)]\npub fn for_test() {}\nfn f() { std::thread::Builder::new(); }\n"), launches, []), true);
  expect("thread::spawn after an early #[cfg(test)] mod;", startRules(rs("crates/flashrail-core/src/x.rs", "#[cfg(test)]\nmod suite;\nfn f() { std::thread::spawn(|| {}); }\n"), launches, []), true);
  expect("thread::spawn in a cfg(all(test, ...)) module", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() {}\n#[cfg(all(test, windows))]\nmod tests { fn t() { std::thread::spawn(|| {}); } }"), launches, []), false);
  expect("thread::scope outside the register", startRules(rs("crates/flashrail-core/src/x.rs", "fn f() { std::thread::scope(|s| {}); }"), launches, []), true);
  expect("thread::spawn imported by name", startRules(rs("crates/flashrail-core/src/x.rs", "use std::thread::{sleep, spawn};\n"), launches, []), true);
  expect("supervisor start in an unlisted file", supervisorRules(rs("crates/flashrail-supervisor/src/x.rs", "CreateProcessW(a)"), launches), true);
  expect("supervisor start in its listed file", supervisorRules(rs("crates/flashrail-supervisor/src/spawn.rs", "CreateProcessW(a)"), launches), false);
  expect("a Tauri path", webviewCrates(rs("crates/flashrail-core/src/x.rs", "fn f(w: &tauri::WebviewWindow) {}")), true);
  expect("a Tauri command attribute", webviewCrates(rs("crates/flashrail-core/src/x.rs", "#[tauri::command]\nfn f() {}")), true);
  expect("a Tauri plugin behind a cfg", webviewCrates(rs("crates/flashrail-core/src/x.rs", "#[cfg(any())]\nuse tauri_plugin_opener::OpenerExt;\n")), true);
  expect("a WebView2 interface", webviewCrates(rs("crates/flashrail-core/tests/x.rs", "use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2;")), true);
  expect("the WebView2 windows-core", webviewCrates(rs("crates/flashrail-core/src/x.rs", "let b = webview2_core::BOOL(1);")), true);
  expect("a crate used whole", webviewCrates(rs("crates/flashrail-core/src/x.rs", "extern crate wry;\n")), true);
  expect("tao", webviewCrates(rs("crates/flashrail-core/src/x.rs", "let e = tao::event::Event::Resumed;")), true);
  expect("Tauri in a comment and a path string", webviewCrates(rs("crates/flashrail-core/src/x.rs", "// was tauri::AppHandle\nlet p = \"tauri::AppHandle\";")), false);
  expect("a name that only contains tauri", webviewCrates(rs("crates/flashrail-core/src/x.rs", "let n = no_tauri::x(); let t = tao_like::y();")), false);
  const probe = [{ file: "crates/flashrail-core/src/x.rs", count: 1, call: "a probe" }];
  const abandons = "fn f() { let a = crate::threads::abandonable(\"n\", || 1); }\n";
  expect("an abandonable call at its listed place", abandonRules(rs("crates/flashrail-core/src/x.rs", abandons), probe), false);
  expect("an abandonable call at an unlisted place", abandonRules(rs("crates/flashrail-core/src/y.rs", abandons), []), true);
  expect("one abandonable call past the count", abandonRules(rs("crates/flashrail-core/src/x.rs", abandons + abandons), probe), true);
  expect("an abandonable call in flashrail-native", abandonRules(rs("crates/flashrail-native/src/x.rs", abandons), []), true);
  expect("abandonable in threads.rs", abandonRules(rs(THREADS, "pub fn abandonable() {}\n"), []), false);
  expect("an abandonable place that is gone", abandonRules([], probe), true);
  const events = (over = {}) => ({
    events: [{ name: "x:changed", type: "Changed", file: "crates/flashrail-core/src/x.rs", class: "change", ...over }],
    intents: [{ name: "flashrail://run", becomes: "Summon::Run" }],
  });
  const declared = (name = "x:changed", type = "Changed") =>
    `pub struct ${type};\nimpl crate::bus::Event for ${type} {\n    const NAME: &'static str = "${name}";\n    type Payload = ();\n}\n`;
  const x = "crates/flashrail-core/src/x.rs";
  expect("a listed event", eventRules(rs(x, declared()), events()), false);
  expect("an event nobody listed", eventRules(rs(x, declared() + declared("y:changed", "Other")), events()), true);
  expect("an event listed as an intent", eventRules(rs(x, declared()), events({ class: "intent" })), true);
  expect("an event under another name than listed", eventRules(rs(x, declared("x:renamed")), events()), true);
  expect("an event taking an intent's name", eventRules(rs(x, declared("flashrail://run")), events({ name: "flashrail://run" })), true);
  expect("an event listed in another file", eventRules(rs("crates/flashrail-core/src/y.rs", declared()), events()), true);
  expect("a listed event that is gone", eventRules(rs(x, "fn f() {}\n"), events()), true);
  expect("two events under one name", eventRules(rs(x, declared() + declared("x:changed", "Again")), {
    ...events(),
    events: [...events().events, { name: "x:changed", type: "Again", file: x, class: "change" }],
  }), true);
  expect("an event in a test module is not the brain's", eventRules(rs(x, declared() + "#[cfg(test)]\nmod tests {\n" + declared("t:x", "Probe") + "}\n"), events()), false);
  expect("an event in a comment is not declared", eventRules(rs(x, declared() + "// impl Event for Gone {}\n"), events()), false);
  expect("an event in flashrail-native is held to the list", eventRules(rs("crates/flashrail-native/src/x.rs", declared()), events()), true);
  const x2 = "crates/flashrail-core/src/x.rs";
  expect("WinRT in a grouped import", winrtRules(rs(x2, "use windows::{Media::Ocr::OcrEngine};\n"), entry), true);
  expect("WinRT beside Win32 in a grouped import", winrtRules(rs(x2, "use windows::{Win32::Foundation::HWND, Foundation::Uri};\n"), entry), true);
  expect("Win32 and core in a grouped import", winrtRules(rs(x2, "use windows::{core::GUID, Win32::{Foundation::HWND, UI::Shell}};\n"), entry), false);
  expect("the windows crate renamed", winrtRules(rs(x2, "use windows as w;\nfn f() { w::Media::Ocr::OcrEngine::new(); }\n"), entry), true);
  expect("abandonable renamed", abandonRules(rs(x2, "use crate::threads::abandonable as quiet;\nfn f() { quiet(&s, \"n\", || 1); }\n"), []), true);
  expect("std::thread renamed", startRules(rs(x2, "use std::thread as t;\nfn f() { t::spawn(|| {}); }\n"), launches, []), true);
  expect("thread::spawn renamed in a group", startRules(rs(x2, "use std::thread::{spawn as go, sleep};\n"), launches, []), true);
  expect("std::thread imported plainly", startRules(rs(x2, "use std::thread::{self, sleep};\nfn f() { thread::sleep(d); }\n"), launches, []), false);
  expect("Command behind a type alias", startRules(rs(x2, "type C = std::process::Command;\nfn f() { C::new(\"a\"); }\n"), launches, []), true);
  expect("CoCreateInstanceFromApp elsewhere", comRules(rs(x2, "CoCreateInstanceFromApp(&A, None, CLSCTX_ALL, None, &mut r)?;")), true);
  const native = "crates/flashrail-native/src/lib.rs";
  const real = "let core = Core::build(Config { paths, startup: Arc::new(RealStartup) }, shell, platform);\n";
  expect("the app builds the core on the real start", appRules(rs(native, real)), false);
  expect("the app builds the core on a fake start", appRules(rs(native, real.replace("RealStartup", "FakeStartup::new()"))), true);
  expect("the app builds the core naming no start", appRules(rs(native, "let core = Core::build(config, shell, platform);\n")), true);
  expect("the app names a fake shell", appRules(rs(native, "let shell = flashrail_core::presenter::FakeShell::new();\n")), true);
  expect("the app's tests use the fakes", appRules(rs(native, "#[cfg(test)]\nmod tests { fn t() { let p = FakePlatform::new(); } }\n")), false);
  expect("a fake in a brain file is not the app's", appRules(rs("crates/flashrail-core/src/x.rs", "let s = FakeStartup::new();\n")), false);
  const asyncs = new Set(["set_preferences", "search"]);
  const app = (text) => rs("crates/flashrail-native/src/ui.rs", text);
  expect("a brain future inside Core::run", brainFutureRules(app("fn f(core: &'static Core) { core.run(async move { flashrail_core::commands::settings::set_preferences(core, p).await }); }\n"), asyncs), false);
  expect("a brain future inside Core::run_cancelling", brainFutureRules(app("fn f(core: &'static Core) { let w = core.run_cancelling(flashrail_core::commands::settings::set_preferences(core, p)); }\n"), asyncs), false);
  expect("a brain future inside Core::wait", brainFutureRules(app("fn f() { let a = core.wait(flashrail_core::commands::search::search(core, q)); }\n"), asyncs), false);
  expect("a brain future by its path, awaited on the executor", brainFutureRules(app("async fn f() { flashrail_core::commands::settings::set_preferences(core, p).await; }\n"), asyncs), true);
  expect("a brain future imported by name", brainFutureRules(app("use flashrail_core::commands::settings::set_preferences;\nasync fn f() { set_preferences(core, p).await; }\n"), asyncs), true);
  expect("a brain future imported in a group", brainFutureRules(app("use flashrail_core::commands::{search::search, settings};\nasync fn f() { search(core, q).await; }\n"), asyncs), true);
  expect("a brain future imported under another name", brainFutureRules(app("use flashrail_core::commands::settings::set_preferences as save;\nasync fn f() { save(core, p).await; }\n"), asyncs), true);
  expect("a brain future through an imported module", brainFutureRules(app("use flashrail_core::commands::settings;\nasync fn f() { settings::set_preferences(core, p).await; }\n"), asyncs), true);
  expect("a brain future through an imported module, inside run", brainFutureRules(app("use flashrail_core::commands::settings;\nfn f() { core.run(async move { settings::set_preferences(core, p).await }); }\n"), asyncs), false);
  expect("a method of the app's own with a brain function's name", brainFutureRules(app("use flashrail_core::commands::search::search;\nfn f(v: &View) { v.search(q); }\n"), asyncs), false);
  expect("a brain future in the app's tests", brainFutureRules(app("#[cfg(test)]\nmod tests { async fn t() { flashrail_core::commands::search::search(core, q).await; } }\n"), asyncs), false);
  const shared = Object.assign(new Set(["apply"]), { modules: new Map([["apply", new Set(["look"])]]) });
  expect("a plain function by its path, sharing an async one's name", brainFutureRules(app("fn f() { flashrail_core::tray::apply(core, true); }\n"), shared), false);
  expect("the async one by its path", brainFutureRules(app("fn f() { flashrail_core::look::apply(core, true); }\n"), shared), true);
  expect("a brain future in a brain file is not the app's", brainFutureRules(rs("crates/flashrail-core/src/x.rs", "async fn f() { crate::search(core, q).await; }\n"), asyncs), false);
  expect("the brain's async names are read", brainAsyncNames(rs("crates/flashrail-core/src/x.rs", "pub async fn alpha() {}\npub fn beta() {}\n#[cfg(test)]\nmod tests { pub async fn gamma() {} }\n")).size === 1 ? [] : [1], false);
  expect("a listed file that is gone", listedFiles(launches, () => false), true);
  expect("a listed file with no reason", listedFiles({ ...launches, supervisor: [{ file: "a" }] }, () => true), true);

  const ui = (text) => rs("crates/flashrail-native/src/ui/x.rs", text);
  expect("a guarded subscription", guardRules(ui("let s = cx.subscribe(&f, |v, _, e, cx| {\n    guard::guard(\"x\", || v.go(cx))\n});\n")), false);
  expect("an unguarded subscription", guardRules(ui("let s = cx.subscribe(&f, |v, _, e, cx| {\n    v.go(cx);\n});\n")), true);
  expect("a polled spawn", guardRules(ui("cx.spawn(async move |v, cx| {\n    guard::polled(\"x\", async move { a.await; }).await\n}).detach();\n")), false);
  expect("an unguarded spawn", guardRules(ui("cx.spawn(async move |v, cx| {\n    let k = a.await;\n}).detach();\n")), true);
  expect("a spawn under the sync guard", guardRules(ui("cx.spawn(async move |v, cx| {\n    guard::guard(\"x\", || 1)\n}).detach();\n")), true);
  expect("an unguarded next frame", guardRules(ui("window.on_next_frame(move |w, cx| { paint(w); });\n")), true);
  expect("an unguarded interceptor", guardRules(ui("cx.intercept_keystrokes(move |e, w, cx| {\n    if e.x { return; }\n    guard::guard(\"k\", || 1);\n});\n")), true);
  expect("an unguarded close", guardRules(ui("window.on_window_should_close(cx, move |_, _| {\n    hide.send(1);\n    false\n})\n")), true);
  expect("an unguarded quit", guardRules(ui("cx.on_app_quit(|_| exit_now()).detach();\n")), true);
  expect("a guarded quit", guardRules(ui("cx.on_app_quit(|_| ui::guard::guard(\"q\", exit_now)).detach();\n")), false);
  expect("an unguarded processor", guardRules(ui("cx.processor(move |v, r: Range<usize>, _, _| {\n    r.map(f).collect()\n})\n")), true);
  expect("an unguarded render", guardRules(ui("impl Render for V {\n    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {\n        div()\n    }\n}\n")), true);
  expect("a guarded render", guardRules(ui("impl Render for V {\n    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {\n        guard(\"r\", || div())\n    }\n}\n")), false);
  expect("an unguarded window procedure", guardRules(ui("unsafe extern \"system\" fn p(h: HWND, m: u32) -> LRESULT {\n    let d = get(h);\n    LRESULT(0)\n}\n")), true);
  expect("a guarded window procedure", guardRules(ui("unsafe extern \"system\" fn p(h: HWND, m: u32) -> LRESULT {\n    crate::ui::guard::guard(\"p\", || LRESULT(0))\n}\n")), false);
  expect("a thread's spawn is not a callback", guardRules(ui("core.threads.spawn(\"t\", w, move |_| { core.start(); });\n")), false);
  expect("a callback in the app's tests", guardRules(ui("#[cfg(test)]\nmod tests { fn t() { cx.on_app_quit(|_| exit_now()); } }\n")), false);

  return { problems: failed, ran };
}
