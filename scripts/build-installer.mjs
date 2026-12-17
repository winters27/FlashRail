/**
 * Builds the installer: `npm run installer`.
 *
 *     node scripts/build-installer.mjs [--exes <folder>] [--out <folder>]
 *
 * It gathers every file the installed copy has into `<out>/stage`, refuses if one is missing or
 * if a program in it needs a Microsoft runtime file that is not there, and packs it with NSIS
 * from `packaging/installer.nsi` into `<out>/FlashRail-<version>-setup.exe`.
 *
 * It builds nothing itself: `cargo build --workspace --release --all-features`,
 * `npm run host:build` and the Node runtime (`npm install` fetches it) come first. `--exes` is
 * where the two programs are, `target/release` unless given; `--out` is `target/installer`.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { inflateSync } from "node:zlib";

const root = resolve(import.meta.dirname, "..");
const args = process.argv.slice(2);
const option = (name, fallback) => {
  const at = args.indexOf(name);
  return resolve(at === -1 ? join(root, fallback) : args[at + 1]);
};
const exes = option("--exes", "target/release");
const out = option("--out", "target/installer");
const stage = join(out, "stage");
const art = join(out, "art");

function stop(why) {
  console.error(`build-installer: ${why}`);
  process.exit(1);
}

/** The C++ runtime files the programs are linked against; a fresh Windows does not have them. */
const RUNTIME = ["msvcp140.dll", "msvcp140_1.dll", "vcruntime140.dll", "vcruntime140_1.dll"];

/** The notices and licences, byte for byte; `third-party.mjs --package` checks the list is whole. */
const NOTICES = ["NOTICE", "THIRD-PARTY.txt", "LICENSE-APACHE-2.0.txt", "public_suffix_list.dat"];

/** Visual Studio's folder of redistributable runtime files, the newest on this PC. */
function runtimeFolder() {
  const found = [];
  for (const base of [process.env["ProgramFiles(x86)"], process.env.ProgramFiles]) {
    const studio = join(base ?? "", "Microsoft Visual Studio");
    if (!base || !existsSync(studio)) continue;
    for (const year of readdirSync(studio)) {
      for (const edition of folders(join(studio, year))) {
        const redist = join(edition, "VC", "Redist", "MSVC");
        for (const version of folders(redist)) {
          for (const set of folders(join(version, "x64"))) {
            if (/\.VC\d+\.CRT$/.test(set)) found.push({ set, version: version.slice(redist.length + 1) });
          }
        }
      }
    }
  }
  found.sort((a, b) => b.version.localeCompare(a.version, "en", { numeric: true }));
  if (!found.length) stop("Visual Studio's C++ redistributable files are not on this PC");
  return found[0].set;
}

function folders(dir) {
  if (!existsSync(dir) || !statSync(dir).isDirectory()) return [];
  return readdirSync(dir, { withFileTypes: true })
    .filter((one) => one.isDirectory())
    .map((one) => join(dir, one.name));
}

/** NSIS's compiler: named by `MAKENSIS`, installed, or the copy Tauri's tools keep. */
function makensis() {
  const places = [
    process.env.MAKENSIS,
    join(process.env["ProgramFiles(x86)"] ?? "", "NSIS", "makensis.exe"),
    join(process.env.LOCALAPPDATA ?? "", "tauri", "NSIS", "makensis.exe"),
  ];
  const found = places.find((one) => one && existsSync(one));
  if (!found) stop("NSIS 3 is not on this PC: `winget install NSIS.NSIS`, or set MAKENSIS to makensis.exe");
  return found;
}

/** The DLLs a program asks for as it starts, lower case. */
export function imports(file) {
  const b = readFileSync(file);
  const pe = b.readUInt32LE(0x3c);
  const count = b.readUInt16LE(pe + 6);
  const table = pe + 24 + b.readUInt16LE(pe + 20);
  const offset = (rva) => {
    for (let at = table; at < table + 40 * count; at += 40) {
      const start = b.readUInt32LE(at + 12);
      if (rva >= start && rva < start + b.readUInt32LE(at + 16)) return rva - start + b.readUInt32LE(at + 20);
    }
    return stop(`${file} cannot be read as a program`);
  };
  const names = [];
  const rva = b.readUInt32LE(pe + 24 + 112 + 8);
  if (rva === 0) return names;
  for (let at = offset(rva); b.readUInt32LE(at + 12) !== 0; at += 20) {
    const name = offset(b.readUInt32LE(at + 12));
    names.push(b.toString("latin1", name, b.indexOf(0, name)).toLowerCase());
  }
  return names;
}

/** Each program in `dir` that asks for a Microsoft runtime file it does not have beside it. */
export function runtimeGaps(dir) {
  const gaps = [];
  for (const name of readdirSync(dir, { recursive: true })) {
    if (!/\.(exe|dll|node)$/i.test(name)) continue;
    const folder = dirname(join(dir, name));
    for (const wanted of imports(join(dir, name))) {
      if (!/^(msvcp|vcruntime|concrt|vccorlib|vcomp|mfc)\d/.test(wanted)) continue;
      if (!existsSync(join(folder, wanted)) && !existsSync(join(dir, wanted))) gaps.push(`${name} needs ${wanted}`);
    }
  }
  return gaps;
}

/** An 8-bit RGB or RGBA PNG, as resvg writes them, as the 24-bit bitmap NSIS reads. */
export function bitmap(png) {
  const width = png.readUInt32BE(16);
  const height = png.readUInt32BE(20);
  const channels = { 2: 3, 6: 4 }[png[25]];
  if (png[24] !== 8 || !channels || png[28] !== 0) stop("the installer's picture is not a plain 8-bit PNG");
  const parts = [];
  for (let at = 8; at < png.length; at += 12 + png.readUInt32BE(at)) {
    if (png.toString("latin1", at + 4, at + 8) === "IDAT") parts.push(png.subarray(at + 8, at + 8 + png.readUInt32BE(at)));
  }
  const raw = inflateSync(Buffer.concat(parts));
  const line = width * channels;
  const pixels = Buffer.alloc(line * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (line + 1)];
    for (let x = 0; x < line; x++) {
      const left = x >= channels ? pixels[y * line + x - channels] : 0;
      const up = y > 0 ? pixels[(y - 1) * line + x] : 0;
      const corner = x >= channels && y > 0 ? pixels[(y - 1) * line + x - channels] : 0;
      const guess = left + up - corner;
      const [a, c, d] = [Math.abs(guess - left), Math.abs(guess - up), Math.abs(guess - corner)];
      const paeth = a <= c && a <= d ? left : c <= d ? up : corner;
      const add = [0, left, up, (left + up) >> 1, paeth][filter];
      pixels[y * line + x] = raw[y * (line + 1) + 1 + x] + add;
    }
  }
  const row = (width * 3 + 3) & ~3;
  const bmp = Buffer.alloc(54 + row * height);
  bmp.write("BM", 0, "latin1");
  bmp.writeUInt32LE(bmp.length, 2);
  bmp.writeUInt32LE(54, 10);
  bmp.writeUInt32LE(40, 14);
  bmp.writeInt32LE(width, 18);
  bmp.writeInt32LE(height, 22);
  bmp.writeUInt16LE(1, 26);
  bmp.writeUInt16LE(24, 28);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      const from = y * line + x * channels;
      const to = 54 + (height - 1 - y) * row + x * 3;
      bmp[to] = pixels[from + 2];
      bmp[to + 1] = pixels[from + 1];
      bmp[to + 2] = pixels[from];
    }
  }
  return bmp;
}

function main() {
  const version = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).version;
  if (!/^\d+\.\d+\.\d+$/.test(version)) stop(`${version} is not a version an installer can carry`);
  const compiler = makensis();
  const runtime = runtimeFolder();

  const carried = [
    [join(exes, "flashrail.exe"), "flashrail.exe"],
    [join(exes, "flashrail-app.exe"), "flashrail-app.exe"],
    [join(exes, "flashrail-dictation.exe"), "flashrail-dictation.exe"],
    ...RUNTIME.map((name) => [join(runtime, name), name]),
    [join(root, "host/dist/host.js"), "host/host.js"],
    [join(root, "host/dist/package.json"), "host/package.json"],
    [join(root, "host/node_modules/@esbuild/win32-x64/esbuild.exe"), "esbuild/esbuild.exe"],
    [join(root, "resources/node/node.exe"), "node/node.exe"],
    [join(root, "resources/node/LICENSE"), "node/LICENSE"],
    [join(root, "resources/node/node_modules"), "node/node_modules"],
    [join(root, "resources/sounds"), "resources/sounds"],
    [join(root, "LICENSE"), "LICENSE"],
    ...NOTICES.map((name) => [join(root, "resources", name), name]),
  ];
  const missing = carried.filter(([from]) => !existsSync(from)).map(([from]) => relative(root, from));
  if (missing.length) stop(`not on disk: ${missing.join(", ")}`);

  rmSync(out, { recursive: true, force: true });
  for (const [from, to] of carried) cpSync(from, join(stage, to), { recursive: true });
  const gaps = runtimeGaps(stage);
  if (gaps.length) stop(`the package is not whole:\n  ${gaps.join("\n  ")}`);

  execFileSync("node", ["scripts/third-party.mjs", "--package", stage], { stdio: "inherit", cwd: root });

  mkdirSync(art, { recursive: true });
  const pictures = join(root, "packaging", "art");
  for (const name of readdirSync(pictures)) {
    writeFileSync(join(art, name.replace(/\.png$/, ".bmp")), bitmap(readFileSync(join(pictures, name))));
  }

  const setup = join(out, `FlashRail-${version}-setup.exe`);
  const defines = { VERSION: version, FILE_VERSION: `${version}.0`, STAGE: stage, ART: art, OUT: setup };
  execFileSync(
    compiler,
    ["/V2", "/WX", "/INPUTCHARSET", "UTF8", ...Object.entries(defines).map(([k, v]) => `/D${k}=${v}`), join(root, "packaging", "installer.nsi")],
    { stdio: "inherit" },
  );
  const bytes = readFileSync(setup);
  console.log(`${relative(root, setup)}: ${(bytes.length / 2 ** 20).toFixed(1)} MB`);
  console.log(`sha256 ${createHash("sha256").update(bytes).digest("hex")}`);
}

if (import.meta.filename === resolve(process.argv[1] ?? "")) main();
