/**
 * Finds the HLSL compiler GPUI's release build needs, and proves it compiles GPUI's shaders.
 *
 * GPUI compiles `shaders.hlsl` with `fxc.exe` only in release builds (its build.rs runs under
 * `not(debug_assertions)`), so a debug `verify` never reaches it and a missing or broken compiler
 * would first show up in a tag build, most of an hour in. Its own finder takes `GPUI_FXC_PATH`,
 * then `where fxc.exe`, then the newest Windows SDK `bin` folder, without checking that this folder
 * holds `fxc.exe` at all. This finder takes `GPUI_FXC_PATH` when it exists, else the newest
 * `Windows Kits\10\bin\<version>\x64\fxc.exe` that exists.
 *
 *   node scripts/find-fxc.mjs              prints the compiler's path
 *   node scripts/find-fxc.mjs --compile    compiles every entry point GPUI's build.rs compiles,
 *                                          with the same arguments, into a temporary folder
 *   node scripts/find-fxc.mjs --github-env appends GPUI_FXC_PATH=<path> to $GITHUB_ENV (for the
 *                                          release workflow, once it builds the native app)
 */
import { spawnSync } from "node:child_process";
import { appendFileSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const VENDORED = join(root, "vendor", "gpui-pre-windows");

function sdkRoots() {
  const roots = [];
  const r = spawnSync("reg", ["query", "HKLM\\SOFTWARE\\WOW6432Node\\Microsoft\\Microsoft SDKs\\Windows\\v10.0", "/v", "InstallationFolder"], { encoding: "utf8" });
  const m = r.status === 0 && /InstallationFolder\s+REG_SZ\s+(.+)/.exec(r.stdout);
  if (m) roots.push(m[1].trim());
  roots.push(join(process.env["ProgramFiles(x86)"] ?? "C:\\Program Files (x86)", "Windows Kits", "10"));
  return [...new Set(roots.map((p) => p.replace(/\\$/, "")))];
}

export function findFxc() {
  const fromEnv = process.env.GPUI_FXC_PATH;
  if (fromEnv && existsSync(fromEnv)) return fromEnv;
  const found = [];
  for (const sdk of sdkRoots()) {
    const bin = join(sdk, "bin");
    if (!existsSync(bin)) continue;
    for (const v of readdirSync(bin)) {
      if (!/^\d+(\.\d+)*$/.test(v)) continue;
      const fxc = join(bin, v, "x64", "fxc.exe");
      if (existsSync(fxc)) found.push({ v: v.split(".").map(Number), fxc });
    }
  }
  found.sort((a, b) => {
    for (let i = 0; i < Math.max(a.v.length, b.v.length); i++) {
      const d = (a.v[i] ?? 0) - (b.v[i] ?? 0);
      if (d) return d;
    }
    return 0;
  });
  return found.at(-1)?.fxc ?? null;
}

/** The modules GPUI's build.rs compiles, read from that build.rs, so a change upstream is followed. */
function entryPoints() {
  const build = readFileSync(join(VENDORED, "build.rs"), "utf8");
  const list = /let modules = \[([^\]]*)\]/.exec(build);
  if (!list) throw new Error(`no \`let modules = [...]\` in ${join(VENDORED, "build.rs")}`);
  const modules = [...list[1].matchAll(/"([a-z_]+)"/g)].map((m) => m[1]);
  return modules.flatMap((m) => [
    { entry: `${m}_vertex`, target: "vs_4_1", name: `${m.toUpperCase()}_VERTEX_BYTES` },
    { entry: `${m}_fragment`, target: "ps_4_1", name: `${m.toUpperCase()}_FRAGMENT_BYTES` },
  ]);
}

const fxc = findFxc();
if (!fxc) {
  console.error("FAIL no fxc.exe: install the Windows 10 or 11 SDK, or set GPUI_FXC_PATH");
  process.exit(1);
}
console.log(`fxc: ${fxc}`);

if (process.argv.includes("--github-env")) {
  if (!process.env.GITHUB_ENV) {
    console.error("FAIL --github-env outside GitHub Actions");
    process.exit(1);
  }
  appendFileSync(process.env.GITHUB_ENV, `GPUI_FXC_PATH=${fxc}\n`);
}

if (process.argv.includes("--compile")) {
  const shaders = join(VENDORED, "src", "shaders.hlsl");
  const source = readFileSync(shaders, "utf8");
  const points = entryPoints();
  let failed = 0;
  if (points.length !== 16) {
    console.error(`FAIL GPUI's build.rs names ${points.length / 2} modules, ${points.length} entry points; this check was written for 16`);
    failed++;
  }
  const out = mkdtempSync(join(tmpdir(), "flashrail-fxc-"));
  try {
    for (const p of points) {
      if (!new RegExp(`\\b${p.entry}\\s*\\(`).test(source)) {
        console.error(`FAIL ${p.entry} is not defined in ${shaders}`);
        failed++;
        continue;
      }
      // GPUI's own arguments (gpui-pre-windows build.rs, compile_shader_impl).
      const r = spawnSync(fxc, ["/T", p.target, "/E", p.entry, "/Fh", join(out, `${p.entry}.h`), "/Vn", p.name, "/O3", shaders], { encoding: "utf8" });
      if (r.status === 0) {
        console.log(`ok   ${p.entry} (${p.target})`);
      } else {
        console.error(`FAIL ${p.entry} (${p.target}): fxc exited ${r.status}\n${r.stderr}${r.stdout}`);
        failed++;
      }
    }
  } finally {
    rmSync(out, { recursive: true, force: true });
  }
  if (failed) {
    console.error(`${failed} FAILED`);
    process.exit(1);
  }
  console.log(`find-fxc: ${points.length} entry points compiled`);
}
