/**
 * Every test executable of `flashrail-core` carries the Common-Controls 6
 * manifest, except the two that are named here with why.
 *
 * The brain links the dialog plugin, whose `TaskDialogIndirect` exists only in
 * version 6 of comctl32. An executable with no manifest is bound to version 5
 * and refuses to start, `STATUS_ENTRYPOINT_NOT_FOUND`, before one test runs,
 * naming nothing (`crates/flashrail-core/build.rs`). Reading the resource out of
 * each file cargo built is the check: a test binary reading its own manifest
 * would not notice a sibling that has none.
 *
 *   node scripts/core-manifests.mjs
 */
import { readFileSync } from "node:fs";
import { spawnSync } from "node:child_process";

const PACKAGE = "flashrail-core";

/**
 * Executables of the package that carry no manifest, and why that is safe.
 * `<kind>/<target>` as cargo names them.
 */
const NONE = {
  "lib/flashrail_core":
    "the library's own test binary: `rustc-link-arg-tests` reaches `tests/` targets only, so " +
    "it has never had one (v0.4.8's `sill_lib` neither); nothing it runs reaches " +
    "`TaskDialogIndirect`, which is why `actions` is an integration test",
  "bin/flashrail-mcp-bridge":
    "the MCP bridge copies bytes over a socket; only `tests/mcp_bridge.rs` starts it, and " +
    "that test fails if it cannot start",
};

/** Fewer than this many executables found means cargo's output was misread. */
const FLOOR = 15;

const RT_MANIFEST = 24;

/** The bytes of resource `type`/`id` (first language), or null when there is none. */
export function resource(file, type, id) {
  const pe = readFileSync(file);
  if (pe.readUInt16LE(0) !== 0x5a4d) throw new Error(`${file} is not a PE file`);

  const header = pe.readUInt32LE(0x3c);
  if (pe.readUInt32LE(header) !== 0x00004550) throw new Error(`${file} has no PE signature`);

  const sections = pe.readUInt16LE(header + 6);
  const optionalSize = pe.readUInt16LE(header + 20);
  const optional = header + 24;
  const magic = pe.readUInt16LE(optional);
  const directories = optional + (magic === 0x20b ? 112 : 96);
  const resourceRva = pe.readUInt32LE(directories + 2 * 8);
  if (resourceRva === 0) return null;

  const table = optional + optionalSize;
  const offsetOf = (rva) => {
    for (let i = 0; i < sections; i += 1) {
      const at = table + i * 40;
      const virtualSize = pe.readUInt32LE(at + 8);
      const virtualAddress = pe.readUInt32LE(at + 12);
      const rawSize = pe.readUInt32LE(at + 16);
      const rawAt = pe.readUInt32LE(at + 20);
      if (rva >= virtualAddress && rva < virtualAddress + Math.max(virtualSize, rawSize)) {
        return rva - virtualAddress + rawAt;
      }
    }
    throw new Error(`${file}: RVA ${rva} is in no section`);
  };

  const base = offsetOf(resourceRva);

  /** The entry of the directory at `dir` whose id is `want`, or the first one when `want` is null. */
  const entry = (dir, want) => {
    const named = pe.readUInt16LE(dir + 12);
    const ids = pe.readUInt16LE(dir + 14);
    for (let i = 0; i < named + ids; i += 1) {
      const at = dir + 16 + i * 8;
      const name = pe.readUInt32LE(at);
      const target = pe.readUInt32LE(at + 4);
      const isName = (name & 0x80000000) !== 0;
      if (want === null || (!isName && name === want)) {
        return { directory: (target & 0x80000000) !== 0, offset: base + (target & 0x7fffffff) };
      }
    }
    return null;
  };

  const kind = entry(base, type);
  if (!kind || !kind.directory) return null;
  const named = entry(kind.offset, id);
  if (!named || !named.directory) return null;
  const language = entry(named.offset, null);
  if (!language || language.directory) return null;

  const dataRva = pe.readUInt32LE(language.offset);
  const size = pe.readUInt32LE(language.offset + 4);
  const at = offsetOf(dataRva);
  return pe.subarray(at, at + size);
}

/** Whether a manifest declares Common-Controls 6. */
export function commonControlsSix(text) {
  return /name=['"]Microsoft\.Windows\.Common-Controls['"]/.test(text) && /version=['"]6\.0\.0\.0['"]/.test(text);
}

/**
 * The package name in a cargo package id.
 *
 * `path+file:///C:/Sill/crates/flashrail-core#0.4.8` when the folder is the
 * package's name, `...#name@0.4.8` when it is not, and `name 0.4.8 (...)` from
 * a cargo older than 1.77.
 */
export function packageOf(id) {
  const named = id.match(/#([^@#]+)@/);
  if (named) return named[1];
  if (id.includes("#")) return decodeURIComponent(id.split("#")[0]).split("/").pop();
  return id.split(" ")[0];
}

const build = spawnSync(
  "cargo",
  ["test", "--workspace", "--locked", "--all-features", "--no-run", "--message-format=json"],
  { encoding: "utf8", shell: false, maxBuffer: 1 << 28 },
);
if (build.status !== 0) {
  console.error(build.stderr);
  console.error(`cargo test --no-run exited ${build.status}`);
  process.exit(1);
}

const found = [];
for (const line of build.stdout.split("\n")) {
  if (!line.startsWith('{"reason":"compiler-artifact"')) continue;
  const artifact = JSON.parse(line);
  if (!artifact.executable) continue;
  if (packageOf(artifact.package_id) !== PACKAGE) continue;
  found.push({ key: `${artifact.target.kind[0]}/${artifact.target.name}`, file: artifact.executable });
}

let problems = 0;
const say = (text) => {
  problems += 1;
  console.error(`  ${text}`);
};

if (found.length < FLOOR) {
  say(`only ${found.length} ${PACKAGE} executables were read from cargo's output, under the floor of ${FLOOR}`);
}

for (const key of Object.keys(NONE)) {
  if (!found.some((one) => one.key === key)) say(`${key} is named as carrying no manifest and cargo built no such executable`);
}

for (const { key, file } of found) {
  const bytes = resource(file, RT_MANIFEST, 1);
  if (key in NONE) {
    if (bytes !== null) say(`${key} now carries a manifest; take it out of NONE in scripts/core-manifests.mjs`);
    continue;
  }
  if (bytes === null) {
    say(`${key} (${file}) carries no manifest, so it is bound to comctl32 5 and cannot start`);
  } else if (!commonControlsSix(bytes.toString("utf8"))) {
    say(`${key} (${file}) has a manifest without Common-Controls 6.0.0.0`);
  }
}

console.log(`${PACKAGE} manifests: ${found.length} executables read, ${Object.keys(NONE).length} named as carrying none`);
process.exit(problems === 0 ? 0 : 1);
