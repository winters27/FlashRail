/**
 * What the executables carry, read from the files themselves.
 *
 * Resources: every executable of `flashrail-native` (the app and each of its test executables) carries exactly
 * one application manifest, byte for byte `crates/flashrail-native/res/flashrail.manifest`, because the
 * vendored GPUI embeds none and a GPUI exe without one fails at start. Every `tests/`
 * executable of `flashrail-core` carries one manifest declaring Common-Controls 6 and the app's
 * DPI awareness (its build.rs); the library's own test binary has none, because `rustc-link-arg-tests` reaches only
 * `tests/` targets. The app and the supervisor carry the icon at 32512 and VERSIONINFO with tauri-build's
 * values for this version (the supervisor's FileDescription "Flashrail (background)", the app's
 * "Flashrail"), and the supervisor, the program people start, carries the same
 * manifest. No executable of `flashrail-native` holds Satoshi's raw WOFF2, which its
 * licence forbids offering. The supervisor's other test executables and the fake app carry no
 * requirement.
 *
 * Imports: the supervisor (`flashrail.exe`, from `crates/flashrail-supervisor`) imports, at load time or
 * delayed, only kernel32, ntdll, user32, advapi32, bcryptprimitives, the C runtime, its
 * `api-ms-win-crt-*` sets and the core sets named in `SUPERVISOR_CORE_SETS`, so it never maps what
 * GPUI maps and stays about 1 MB at rest. No DLL the app (`flashrail-app.exe`) imports at load time has
 * a file of its name in the app's own folder, which the loader would take before System32's.
 *
 * Licences: every package the workspace build compiles and links into `flashrail-app.exe` or the
 * supervisor (cargo's unit graph of the same build; not a build script, a proc-macro or what only
 * they use, not a member) is named by version in `resources/THIRD-PARTY.txt`, which
 * `third-party.mjs` makes from the dependency tree; the tree is an approximation of the build.
 *
 * The executables come from cargo's own report (`--message-format=json`), never from a folder
 * listing, so a stale exe in `target` is never what gets checked. Both cargo runs reuse what
 * `verify:rust` built. The reader checks itself first against `notepad.exe`, so a reader that
 * parses nothing cannot pass.
 *
 * Run: node scripts/verify-exe.mjs
 */
import { spawnSync } from "node:child_process";
import { existsSync, lstatSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const SATOSHI = join(root, "src", "lib", "theme", "fonts", "Satoshi-Variable.woff2");
const FLASHRAIL_MANIFEST = join(root, "crates", "flashrail-native", "res", "flashrail.manifest");
const VERSION = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;

const RT_ICON = 3;
const RT_ICON_GROUP = 14;
const RT_VERSION = 16;
const ICONS = join(root, "crates", "flashrail-native", "res", "icons");
const RT_MANIFEST = 24;

/** DLLs the supervisor may import. Matched lowercased. */
const SUPERVISOR_DLLS = new Set([
  "kernel32.dll",
  "ntdll.dll",
  "user32.dll",
  "advapi32.dll",
  "bcryptprimitives.dll",
  "vcruntime140.dll",
  "vcruntime140_1.dll",
  "ucrtbase.dll",
]);
/**
 * The CRT's API sets, and the core sets measured in the supervisor's imports, by name. Not every
 * `api-ms-win-core-*`: `-winrt-*` and `-com-*` map combase, which the list exists to keep out.
 */
const SUPERVISOR_DLL_SETS = /^api-ms-win-crt-[a-z0-9-]+\.dll$/;
const SUPERVISOR_CORE_SETS = new Set(["api-ms-win-core-synch-l1-2-0.dll"]);
const supervisorMay = (dll) => SUPERVISOR_DLLS.has(dll) || SUPERVISOR_CORE_SETS.has(dll) || SUPERVISOR_DLL_SETS.test(dll);

let failures = 0;
const fail = (what, why) => {
  failures++;
  console.log(`FAIL ${what}: ${why}`);
};
const ok = (what) => console.log(`ok   ${what}`);

// ---- a small PE reader: sections, data directories, imports, delay imports, resources ----

function readPe(buf) {
  if (buf.readUInt16LE(0) !== 0x5a4d) throw new Error("no MZ header");
  const pe = buf.readUInt32LE(0x3c);
  if (buf.readUInt32LE(pe) !== 0x4550) throw new Error("no PE signature");
  const coff = pe + 4;
  const sectionCount = buf.readUInt16LE(coff + 2);
  const optionalSize = buf.readUInt16LE(coff + 16);
  const opt = coff + 20;
  const magic = buf.readUInt16LE(opt);
  const pe32plus = magic === 0x20b;
  if (!pe32plus && magic !== 0x10b) throw new Error(`unknown optional header magic ${magic}`);
  const imageBase = pe32plus ? Number(buf.readBigUInt64LE(opt + 24)) : buf.readUInt32LE(opt + 28);
  const dirCount = buf.readUInt32LE(opt + (pe32plus ? 108 : 92));
  const dirBase = opt + (pe32plus ? 112 : 96);
  const dirs = [];
  for (let i = 0; i < dirCount; i++) {
    dirs.push({ rva: buf.readUInt32LE(dirBase + i * 8), size: buf.readUInt32LE(dirBase + i * 8 + 4) });
  }
  const sections = [];
  const sectionBase = opt + optionalSize;
  for (let i = 0; i < sectionCount; i++) {
    const s = sectionBase + i * 40;
    sections.push({
      va: buf.readUInt32LE(s + 12),
      vsize: buf.readUInt32LE(s + 8),
      rawSize: buf.readUInt32LE(s + 16),
      raw: buf.readUInt32LE(s + 20),
    });
  }
  const offset = (rva) => {
    for (const s of sections) {
      if (rva >= s.va && rva < s.va + Math.max(s.vsize, s.rawSize)) return rva - s.va + s.raw;
    }
    throw new Error(`rva 0x${rva.toString(16)} is in no section`);
  };
  const cstring = (rva) => {
    const at = offset(rva);
    return buf.toString("latin1", at, buf.indexOf(0, at));
  };
  return { buf, dirs, imageBase, offset, cstring };
}

function imports(pe) {
  const names = [];
  const dir = pe.dirs[1];
  if (dir && dir.rva) {
    for (let at = pe.offset(dir.rva); ; at += 20) {
      const nameRva = pe.buf.readUInt32LE(at + 12);
      if (nameRva === 0 && pe.buf.readUInt32LE(at) === 0 && pe.buf.readUInt32LE(at + 16) === 0) break;
      names.push(pe.cstring(nameRva).toLowerCase());
    }
  }
  const delayed = [];
  const delay = pe.dirs[13];
  if (delay && delay.rva) {
    for (let at = pe.offset(delay.rva); ; at += 32) {
      const attributes = pe.buf.readUInt32LE(at);
      const nameField = pe.buf.readUInt32LE(at + 4);
      if (nameField === 0) break;
      // Attribute bit 1: the fields are RVAs (every modern linker); otherwise virtual addresses.
      const nameRva = attributes & 1 ? nameField : nameField - pe.imageBase;
      delayed.push(pe.cstring(nameRva).toLowerCase());
    }
  }
  return { names, delayed };
}

function resources(pe) {
  const out = [];
  const dir = pe.dirs[2];
  if (!dir || !dir.rva) return out;
  const base = pe.offset(dir.rva);
  const b = pe.buf;
  const entries = (at) => {
    const count = b.readUInt16LE(at + 12) + b.readUInt16LE(at + 14);
    const list = [];
    for (let i = 0; i < count; i++) {
      const e = at + 16 + i * 8;
      const nameField = b.readUInt32LE(e);
      const target = b.readUInt32LE(e + 4);
      let id;
      if (nameField & 0x80000000) {
        const s = base + (nameField & 0x7fffffff);
        id = b.toString("utf16le", s + 2, s + 2 + b.readUInt16LE(s) * 2);
      } else {
        id = nameField;
      }
      list.push({ id, sub: (target & 0x80000000) !== 0, at: base + (target & 0x7fffffff) });
    }
    return list;
  };
  for (const type of entries(base)) {
    if (!type.sub) continue;
    for (const name of entries(type.at)) {
      if (!name.sub) continue;
      for (const lang of entries(name.at)) {
        const dataRva = b.readUInt32LE(lang.at);
        const size = b.readUInt32LE(lang.at + 4);
        const at = pe.offset(dataRva);
        out.push({ type: type.id, name: name.id, lang: lang.id, data: b.subarray(at, at + size) });
      }
    }
  }
  return out;
}

/** Each image of an .ico file, in its order: `{ side, data }` (a side of 0 is 256). */
function icoImages(buf) {
  const count = buf.readUInt16LE(4);
  const out = [];
  for (let i = 0; i < count; i++) {
    const e = 6 + i * 16;
    const size = buf.readUInt32LE(e + 8);
    const at = buf.readUInt32LE(e + 12);
    out.push({ side: buf[e], data: buf.subarray(at, at + size) });
  }
  return out;
}

/**
 * Why icon group `id` in `res` is not the .ico file `ico`, or null: each of its images is read
 * back through the group's entries and compared with the file's, size by size, byte for byte.
 */
function iconProblem(res, id, ico) {
  const group = res.find((r) => r.type === RT_ICON_GROUP && r.name === id);
  if (!group) return `no icon group ${id}`;
  const want = icoImages(ico);
  const count = group.data.readUInt16LE(4);
  if (count !== want.length) return `icon group ${id} holds ${count} images, the file ${want.length}`;
  for (let i = 0; i < count; i++) {
    const e = 6 + i * 14;
    const side = group.data[e];
    const image = res.find((r) => r.type === RT_ICON && r.name === group.data.readUInt16LE(e + 12));
    if (side !== want[i].side) return `icon group ${id}'s image ${i} is ${side || 256} px, the file's ${want[i].side || 256}`;
    if (!image || !image.data.equals(want[i].data)) return `icon group ${id}'s ${side || 256} px image is not the file's`;
  }
  return null;
}

/** VS_VERSIONINFO: the fixed file version and every string of every StringFileInfo table. */
function versionInfo(data) {
  const strings = {};
  let fixed = null;
  const block = (at, depth) => {
    const length = data.readUInt16LE(at);
    const valueLength = data.readUInt16LE(at + 2);
    const isText = data.readUInt16LE(at + 4) === 1;
    let p = at + 6;
    let key = "";
    while (data.readUInt16LE(p) !== 0) {
      key += String.fromCharCode(data.readUInt16LE(p));
      p += 2;
    }
    p += 2;
    p = (p + 3) & ~3;
    if (depth === 0 && key === "VS_VERSION_INFO" && valueLength >= 52) {
      if (data.readUInt32LE(p) !== 0xfeef04bd) throw new Error("VS_FIXEDFILEINFO signature missing");
      const ms = data.readUInt32LE(p + 8);
      const ls = data.readUInt32LE(p + 12);
      fixed = [ms >>> 16, ms & 0xffff, ls >>> 16, ls & 0xffff];
    }
    if (depth === 3 && isText) {
      strings[key] = data.toString("utf16le", p, p + Math.max(0, valueLength - 1) * 2);
    }
    p += isText ? valueLength * 2 : valueLength;
    p = (p + 3) & ~3;
    while (p < at + length) {
      const childLength = data.readUInt16LE(p);
      if (childLength === 0) break;
      block(p, depth + 1);
      p = (p + childLength + 3) & ~3;
    }
  };
  block(0, 0);
  return { fixed, strings };
}

// ---- the reader checks itself first ----

function selfTest() {
  const notepad = join(process.env.SystemRoot ?? "C:\\Windows", "System32", "notepad.exe");
  const pe = readPe(readFileSync(notepad));
  const res = resources(pe);
  const { names, delayed } = imports(pe);
  const version = res.find((r) => r.type === RT_VERSION);
  const checks = [
    ["finds notepad's imports, user32 among them", names.includes("user32.dll")],
    ["finds notepad's delay imports", delayed.length > 0],
    ["finds an import outside the supervisor's list", names.some((n) => !supervisorMay(n))],
    ["refuses RoInitialize's set, which maps combase", !supervisorMay("api-ms-win-core-winrt-l1-1-0.dll")],
    ["refuses a COM set", !supervisorMay("api-ms-win-core-com-l1-1-0.dll")],
    ["allows the measured synch set and a CRT set", supervisorMay("api-ms-win-core-synch-l1-2-0.dll") && supervisorMay("api-ms-win-crt-runtime-l1-1-0.dll")],
    ["finds notepad's manifest", res.filter((r) => r.type === RT_MANIFEST).length === 1],
    ["finds notepad's icon groups", res.some((r) => r.type === RT_ICON_GROUP)],
    ["reads notepad's CompanyName", version && /Microsoft/.test(versionInfo(version.data).strings.CompanyName ?? "")],
    ["reads notepad's fixed version", version && versionInfo(version.data).fixed?.[0] >= 10],
    ["finds a planted byte sequence", Buffer.concat([Buffer.alloc(9), Buffer.from("wOF2abc")]).indexOf(Buffer.from("wOF2abc")) === 9],
    [
      "reads a package id in each of cargo's forms",
      packageOf("registry+https://github.com/rust-lang/crates.io-index#syn@2.0.119") === "syn 2.0.119" &&
        packageOf("path+file:///C:/Sill/vendor/gpui-pre#0.3.12") === "gpui-pre 0.3.12" &&
        packageOf("syn 2.0.119 (registry+https://github.com/rust-lang/crates.io-index)") === "syn 2.0.119",
    ],
    [
      "names a compiled crate the notice leaves out, and no build script or proc-macro",
      JSON.stringify(
        unnamed(
          [
            ["named", "lib"],
            ["left-out", "lib"],
            ["a-macro", "proc-macro"],
            ["a-script", "custom-build"],
            ["a-build-scripts-own", "lib"],
          ].map(([name, kind]) => ({
            package_id: `registry+https://github.com/rust-lang/crates.io-index#${name}@1.0.0`,
            manifest_path: `C:\\registry\\${name}\\Cargo.toml`,
            target: { kind: [kind] },
          })),
          "named 1.0.0 | MIT | crates.io | https://example.org\n",
          new Set(["named 1.0.0", "left-out 1.0.0", "a-macro 1.0.0", "a-script 1.0.0"]),
        ),
      ) === JSON.stringify(["left-out 1.0.0"]),
    ],
  ];
  for (const [what, passed] of checks) {
    if (passed) ok(`self-test: ${what}`);
    else fail("self-test", what);
  }
}

// ---- the executables cargo reports ----

/** Each workspace member's manifest path, lowercased, to its package name. */
function memberNames() {
  const r = spawnSync("cargo", ["metadata", "--format-version", "1", "--no-deps", "--locked"], { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 });
  if (r.status !== 0) throw new Error(`cargo metadata exited ${r.status}: ${r.stderr}`);
  return new Map(JSON.parse(r.stdout).packages.map((p) => [p.manifest_path.toLowerCase(), p.name]));
}
const members = memberNames();

/**
 * A cargo package id as `name version`: `registry+https://...#syn@2.0.119`, a git or path id
 * whose name is its last path part (`path+file:///C:/x/syn#2.0.119`), or the older
 * `syn 2.0.119 (registry+...)`.
 */
function packageOf(id) {
  const old = /^(\S+) (\S+) \(/.exec(id);
  if (old) return `${old[1]} ${old[2]}`;
  const hash = id.lastIndexOf("#");
  if (hash < 0) return id;
  const after = id.slice(hash + 1);
  const at = after.lastIndexOf("@");
  if (at >= 0) return `${after.slice(0, at)} ${after.slice(at + 1)}`;
  const path = id.slice(0, hash).replace(/[/\\]+$/, "");
  return `${path.slice(path.search(/[^/\\]*$/))} ${after}`;
}

/**
 * The packages linked into the two programs that ship, `flashrail-app.exe` and the supervisor's
 * `flashrail.exe`: from cargo's own unit graph for the same build, every unit those
 * programs' units reach, never through a build script's run or into a proc-macro. A build
 * script's own dependencies (cc, embed-resource, ort's downloader) are compiled by the same
 * build and run on this machine only, and `cargo metadata` cannot tell them apart (its resolve
 * unifies features, so ort's downloader reads as ort's own dependency). The unit graph is
 * cargo's plan for exactly this build; `--unit-graph` is unstable, read with the pinned
 * toolchain's `RUSTC_BOOTSTRAP`, and builds nothing.
 */
function linked(args) {
  const r = spawnSync("cargo", [...args, "--unit-graph", "-Z", "unstable-options"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 1 << 28,
    env: { ...process.env, RUSTC_BOOTSTRAP: "1" },
  });
  if (r.status !== 0) {
    fail(`cargo ${args.join(" ")} --unit-graph`, `exited ${r.status}: ${r.stderr}`);
    return new Set();
  }
  const { units } = JSON.parse(r.stdout);
  const shipped = (u) =>
    u.mode === "build" &&
    u.target.kind.includes("bin") &&
    ((packageOf(u.pkg_id).startsWith("flashrail-native ") && u.target.name === "flashrail-app") ||
      (packageOf(u.pkg_id).startsWith("flashrail-supervisor ") && u.target.name === "flashrail") ||
      (packageOf(u.pkg_id).startsWith("flashrail-dictation ") && u.target.name === "flashrail-dictation"));
  const queue = units.map((u, at) => [u, at]).filter(([u]) => shipped(u)).map(([, at]) => at);
  if (queue.length !== 3) fail("the unit graph", `holds ${queue.length} shipped programs, wanted flashrail-app, flashrail and flashrail-dictation`);
  const reached = new Set();
  while (queue.length) {
    const at = queue.pop();
    if (reached.has(at)) continue;
    const unit = units[at];
    if (unit.mode !== "build" || unit.target.kind.includes("proc-macro") || unit.target.kind.includes("custom-build")) continue;
    reached.add(at);
    for (const dep of unit.dependencies) queue.push(dep.index);
  }
  return new Set([...reached].map((at) => packageOf(units[at].pkg_id)));
}

/**
 * The packages compiled into what ships that the licence notice does not name: every
 * `compiler-artifact` of the build that is not a workspace member's, a build script or a
 * proc-macro, and that a program can link (`shipped`), checked by name and version against
 * `resources/THIRD-PARTY.txt`'s lines. The notice comes from the dependency tree's
 * approximation; this is what the compiler built.
 */
function unnamed(artifacts, notice, shipped) {
  const named = new Set(
    notice
      .split(/\r?\n/)
      .map((line) => /^(\S+) (\S+) \|/.exec(line))
      .filter(Boolean)
      .map((m) => `${m[1]} ${m[2]}`),
  );
  const missing = new Set();
  for (const m of artifacts) {
    const kinds = m.target?.kind ?? [];
    if (kinds.includes("custom-build") || kinds.includes("proc-macro")) continue;
    if (members.has(m.manifest_path.toLowerCase())) continue;
    const pkg = packageOf(m.package_id);
    if (shipped.has(pkg) && !named.has(pkg)) missing.add(pkg);
  }
  return [...missing].sort();
}

/** The `compiler-artifact` messages of the last `cargo build` run, for the licence check. */
let built = [];

function cargoExecutables(args) {
  const r = spawnSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 30, stdio: ["ignore", "pipe", "inherit"] });
  if (r.status !== 0) {
    fail(`cargo ${args.join(" ")}`, `exited ${r.status}`);
    return [];
  }
  const found = [];
  const artifacts = [];
  for (const line of r.stdout.split("\n")) {
    if (!line.startsWith("{")) continue;
    const m = JSON.parse(line);
    if (m.reason === "compiler-artifact") artifacts.push(m);
    if (m.reason !== "compiler-artifact" || !m.executable) continue;
    found.push({
      pkg: members.get(m.manifest_path.toLowerCase()) ?? "(not a member)",
      kind: m.target.kind[0],
      name: m.target.name,
      test: m.profile.test,
      exe: m.executable,
    });
  }
  if (args[0] === "build") built = artifacts;
  return found;
}

function checkManifest(exe, res, expected) {
  const manifests = res.filter((r) => r.type === RT_MANIFEST);
  if (manifests.length !== 1) return fail(exe, `${manifests.length} application manifests, wanted exactly one`);
  if (manifests[0].name !== 1) return fail(exe, `the manifest is resource ${manifests[0].name}, not 1`);
  if (!manifests[0].data.equals(expected)) return fail(exe, "the embedded manifest is not crates/flashrail-native/res/flashrail.manifest");
  ok(`${exe}: flashrail.manifest`);
}

/**
 * Task Manager's Processes tab names a process by its FileDescription: the app is "Flashrail" and the
 * supervisor "Flashrail (background)", so the pair reads as one Flashrail and its helper.
 */
function checkVersion(exe, res, description) {
  const icon = iconProblem(res, 32512, readFileSync(join(ICONS, "icon.ico")));
  if (icon) fail(exe, `${icon} (crates/flashrail-native/res/icons/icon.ico)`);
  const version = res.find((r) => r.type === RT_VERSION);
  if (!version) return fail(exe, "no VERSIONINFO");
  const { fixed, strings } = versionInfo(version.data);
  const [major, minor, patch] = VERSION.split(/[.+-]/).map(Number);
  const want = { CompanyName: "winters", FileDescription: description, FileVersion: VERSION, ProductName: "Flashrail", ProductVersion: VERSION };
  for (const [key, value] of Object.entries(want)) {
    if (strings[key] !== value) fail(exe, `VERSIONINFO ${key} is ${JSON.stringify(strings[key])}, wanted ${JSON.stringify(value)}`);
  }
  if (!fixed || fixed[0] !== major || fixed[1] !== minor || fixed[2] !== patch) {
    fail(exe, `FILEVERSION is ${fixed?.join(",")}, wanted ${major},${minor},${patch},0`);
  }
  ok(`${exe}: icon 32512 and VERSIONINFO ${strings.FileVersion}, described as ${JSON.stringify(strings.FileDescription)}`);
}

selfTest();

if (!existsSync(SATOSHI)) {
  fail(SATOSHI, "missing, so the raw-font audit cannot run: run `npm run fonts`");
}
const satoshiHead = existsSync(SATOSHI) ? readFileSync(SATOSHI).subarray(0, 64) : null;
const flashrailManifest = readFileSync(FLASHRAIL_MANIFEST);
for (const marker of ["<longPathAware", ">true</longPathAware>", ">PerMonitorV2<", ">true/pm<", 'version="6.0.0.0"', "{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"]) {
  if (!flashrailManifest.includes(marker)) fail(FLASHRAIL_MANIFEST, `does not contain ${marker}`);
}

const all = [
  ...cargoExecutables(["test", "--workspace", "--locked", "--all-features", "--no-run", "--message-format=json"]),
  ...cargoExecutables(["build", "--workspace", "--locked", "--all-features", "--message-format=json"]),
];
const seen = new Map();
for (const e of all) seen.set(e.exe, e);
const exes = [...seen.values()];

const app = exes.find((e) => e.pkg === "flashrail-native" && e.kind === "bin" && !e.test);
const supervisor = exes.find((e) => e.pkg === "flashrail-supervisor" && e.kind === "bin" && e.name === "flashrail" && !e.test);
const dictation = exes.find((e) => e.pkg === "flashrail-dictation" && e.kind === "bin" && e.name === "flashrail-dictation" && !e.test);
const nativeExes = exes.filter((e) => e.pkg === "flashrail-native");
if (!app) fail("flashrail-native", "cargo reported no app binary");
if (!supervisor) fail("flashrail-supervisor", "cargo reported no supervisor binary named flashrail");
if (!dictation) fail("flashrail-dictation", "cargo reported no dictation worker binary named flashrail-dictation");
if (!nativeExes.some((e) => e.test)) fail("flashrail-native", "cargo reported no test executable");
const coreTests = exes.filter((e) => e.pkg === "flashrail-core" && e.test && e.kind === "test");
if (coreTests.length === 0) fail("flashrail-core", "cargo reported no tests/ executable");

for (const e of exes) {
  const buf = readFileSync(e.exe);
  const pe = readPe(buf);
  const res = resources(pe);
  if (e.pkg === "flashrail-native") {
    checkManifest(e.exe, res, flashrailManifest);
    if (satoshiHead && buf.indexOf(satoshiHead) !== -1) fail(e.exe, "holds Satoshi's raw WOFF2 (embed it masked, see crates/flashrail-native/src/fonts.rs)");
  }
  if (e.pkg === "flashrail-core" && e.test && e.kind === "test") {
    const manifests = res.filter((r) => r.type === RT_MANIFEST);
    const text = manifests[0]?.data.toString("utf8") ?? "";
    if (manifests.length !== 1 || !/Microsoft\.Windows\.Common-Controls/.test(text) || !/version=['"]6\.0\.0\.0['"]/.test(text)) {
      fail(e.exe, "does not carry exactly one manifest declaring Common-Controls 6 (crates/flashrail-core/build.rs)");
    } else if (!/<dpiAwareness[^>]*>PerMonitorV2</.test(text)) {
      fail(e.exe, "does not declare the app's DPI awareness, PerMonitorV2 (crates/flashrail-core/tests/dpi.manifest)");
    } else {
      ok(`${e.exe}: Common-Controls 6, PerMonitorV2`);
    }
  }
}
function checkNoLocalDllImports(exe, pe) {
  // The loader takes a DLL from the program's own folder before System32's. A build puts files
  // there (ort's link to its DirectML), and a link a process cannot follow stops the program
  // before any of it runs, so no DLL it needs at its start may share a name with one.
  const names = [...new Set(imports(pe).names)];
  const folder = dirname(exe);
  const beside = names.filter((dll) => {
    try {
      lstatSync(join(folder, dll));
      return true;
    } catch {
      return false;
    }
  });
  if (names.length === 0) fail(exe, "no imports read at all");
  else if (beside.length) {
    fail(exe, `imports ${beside.join(", ")} at load time, and a file of that name is beside it, which the loader would take before System32's (load it on first use, as crates/flashrail-dictation/build.rs does for DirectML)`);
  } else ok(`${exe}: no import at load time is a file of its own folder`);
}
if (app) {
  const pe = readPe(readFileSync(app.exe));
  checkVersion(app.exe, resources(pe), "Flashrail");
  // The tray's mark for a dark taskbar and for a light one (crates/flashrail-native/build.rs).
  for (const [id, file] of [[32513, "tray-dark.ico"], [32514, "tray-light.ico"]]) {
    const problem = iconProblem(resources(pe), id, readFileSync(join(ICONS, file)));
    if (problem) fail(app.exe, `${problem}, the tray's mark (crates/flashrail-native/res/icons/${file})`);
    else ok(`${app.exe}: tray mark ${id} is ${file}, every size`);
  }
  checkNoLocalDllImports(app.exe, pe);
}
if (dictation) {
  const pe = readPe(readFileSync(dictation.exe));
  const res = resources(pe);
  checkVersion(dictation.exe, res, "FlashRail Dictation");
  checkManifest(dictation.exe, res, flashrailManifest);
  checkNoLocalDllImports(dictation.exe, pe);
}
if (supervisor) {
  const pe = readPe(readFileSync(supervisor.exe));
  checkVersion(supervisor.exe, resources(pe), "Flashrail (background)");
  checkManifest(supervisor.exe, resources(pe), flashrailManifest);
  const found = imports(pe);
  const names = [...new Set(found.names)];
  const delayed = [...new Set(found.delayed)];
  const outside = [...names, ...delayed.map((d) => `${d} (delayed)`)].filter((n) => {
    const dll = n.replace(" (delayed)", "");
    return !supervisorMay(dll);
  });
  if (names.length === 0) fail(supervisor.exe, "no imports read at all");
  if (outside.length) fail(supervisor.exe, `imports outside the supervisor's list: ${outside.join(", ")}`);
  else ok(`${supervisor.exe}: imports ${names.join(", ")}${delayed.length ? `; delayed ${delayed.join(", ")}` : ""}`);
}

const notice = readFileSync(join(root, "resources", "THIRD-PARTY.txt"), "utf8");
const compiled = new Set(built.map((m) => m.package_id)).size;
const shipped = linked(["build", "--workspace", "--locked", "--all-features"]);
const missing = unnamed(built, notice, shipped);
const builtPackages = new Set(built.map((m) => packageOf(m.package_id)));
const planned = [...shipped].filter((pkg) => !builtPackages.has(pkg));
if (planned.length) fail("the unit graph", `links ${planned.join(", ")}, which the build did not compile`);
else ok(`the unit graph's ${shipped.size} linked packages are all among those the build compiled`);
if (built.length === 0) fail("cargo build", "reported no compiled package");
else if (missing.length) {
  fail("resources/THIRD-PARTY.txt", `does not name ${missing.join(", ")}, which the build compiled (run node scripts/third-party.mjs)`);
} else ok(`resources/THIRD-PARTY.txt names every one of the ${shipped.size} packages the shipped programs link (of ${compiled} compiled)`);

console.log(`${exes.length} executables read`);
if (failures) {
  console.log(`${failures} FAILED`);
  process.exit(1);
}
console.log("verify-exe: all checks passed");
