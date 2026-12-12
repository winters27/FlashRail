/**
 * Writes `crates/flashrail-native/src/ui/engines.rs` from the `simple-icons` npm package: the
 * marks of the built-in web search engines Flashrail offers (`websearch.rs` ENGINES), drawn as
 * vectors as a web search row's icon (`engine_art.rs`).
 *
 * The package is not a dependency. It was fetched once, at one pinned version, from the npm
 * registry (`npm pack simple-icons@16.37.0`) and unpacked into a folder of its own; this script
 * reads that folder and writes a committed table, so the build never sees the package:
 *
 *   node scripts/vendor-engine-marks.mjs <the unpacked package folder>
 *
 * Each path is rewritten in absolute commands the launcher's path reader takes (M, L, C and Z,
 * one letter per segment) on the 256-unit box Flashrail's own mark uses: relative commands made
 * absolute, H and V as lines, S, Q and T as cubics, and each arc as cubics of at most a quarter
 * turn. Simple Icons is CC0-1.0; the marks are their owners' trademarks, which `resources/NOTICE`
 * says. An engine Simple Icons has no mark for (Bing) is not written, and its badge is the globe.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const OUT = join(root, "crates", "flashrail-native", "src", "ui", "engines.rs");
/** The one version vendored: published 2026-11-08, at least two weeks before it was taken. */
export const VERSION = "16.37.0";
/** Flashrail's engine id, and the Simple Icons slug of its mark. */
export const ENGINES = [
  ["duckduckgo", "duckduckgo"],
  ["google", "google"],
  ["brave", "brave"],
  ["startpage", "startpage"],
  ["wikipedia", "wikipedia"],
  ["youtube", "youtube"],
  ["perplexity", "perplexity"],
  ["ecosia", "ecosia"],
  ["kagi", "kagi"],
  ["qwant", "qwant"],
  ["googlemaps", "googlemaps"],
  ["reddit", "reddit"],
  ["github", "github"],
  ["stackoverflow", "stackoverflow"],
];
const BOX = 256 / 24;

/** The commands of an SVG path, each `[letter, numbers]`, with an arc's flags read as single digits. */
export function parse(d) {
  const out = [];
  let i = 0;
  const space = () => {
    while (i < d.length && /[\s,]/.test(d[i])) i++;
  };
  const number = () => {
    space();
    const m = /^[+-]?(?:\d*\.\d+|\d+\.?)(?:[eE][+-]?\d+)?/.exec(d.slice(i));
    if (!m) throw new Error(`a number at ${i} of ${d.slice(i, i + 12)}`);
    i += m[0].length;
    return Number(m[0]);
  };
  const flag = () => {
    space();
    const c = d[i++];
    if (c !== "0" && c !== "1") throw new Error(`an arc flag at ${i - 1}: ${c}`);
    return Number(c);
  };
  const counts = { M: 2, L: 2, H: 1, V: 1, C: 6, S: 4, Q: 4, T: 2, A: 7, Z: 0 };
  let command = null;
  for (;;) {
    space();
    if (i >= d.length) break;
    if (/[a-zA-Z]/.test(d[i])) {
      command = d[i++];
      if (command.toUpperCase() === "Z") {
        out.push([command, []]);
        continue;
      }
    } else if (command === null) {
      throw new Error(`numbers before a command at ${i}`);
    }
    const upper = command.toUpperCase();
    const numbers =
      upper === "A"
        ? [number(), number(), number(), flag(), flag(), number(), number()]
        : Array.from({ length: counts[upper] }, number);
    out.push([command, numbers]);
    // Numbers after a move are lines.
    if (upper === "M") command = command === "m" ? "l" : "L";
  }
  return out;
}

/** An arc from `(x1, y1)` to `(x2, y2)` as cubics, each `[c1x, c1y, c2x, c2y, x, y]` (SVG 1.1 F.6.5). */
export function arc(x1, y1, rx, ry, angle, large, sweep, x2, y2) {
  if (rx === 0 || ry === 0) return [[x1, y1, x2, y2, x2, y2]];
  rx = Math.abs(rx);
  ry = Math.abs(ry);
  const phi = (angle * Math.PI) / 180;
  const [cos, sin] = [Math.cos(phi), Math.sin(phi)];
  const dx = (x1 - x2) / 2;
  const dy = (y1 - y2) / 2;
  const x1p = cos * dx + sin * dy;
  const y1p = -sin * dx + cos * dy;
  const lambda = (x1p * x1p) / (rx * rx) + (y1p * y1p) / (ry * ry);
  if (lambda > 1) {
    rx *= Math.sqrt(lambda);
    ry *= Math.sqrt(lambda);
  }
  const num = rx * rx * ry * ry - rx * rx * y1p * y1p - ry * ry * x1p * x1p;
  const den = rx * rx * y1p * y1p + ry * ry * x1p * x1p;
  const coef = (large === sweep ? -1 : 1) * Math.sqrt(Math.max(0, num / den));
  const cxp = (coef * rx * y1p) / ry;
  const cyp = (-coef * ry * x1p) / rx;
  const cx = cos * cxp - sin * cyp + (x1 + x2) / 2;
  const cy = sin * cxp + cos * cyp + (y1 + y2) / 2;
  const angleOf = (ux, uy, vx, vy) => {
    const a = Math.atan2(ux * vy - uy * vx, ux * vx + uy * vy);
    return a;
  };
  const theta = angleOf(1, 0, (x1p - cxp) / rx, (y1p - cyp) / ry);
  let delta = angleOf((x1p - cxp) / rx, (y1p - cyp) / ry, (-x1p - cxp) / rx, (-y1p - cyp) / ry);
  if (!sweep && delta > 0) delta -= 2 * Math.PI;
  if (sweep && delta < 0) delta += 2 * Math.PI;
  const n = Math.max(1, Math.ceil(Math.abs(delta) / (Math.PI / 2) - 1e-9));
  const step = delta / n;
  const t = (4 / 3) * Math.tan(step / 4);
  const at = (x, y) => [cos * rx * x - sin * ry * y + cx, sin * rx * x + cos * ry * y + cy];
  const out = [];
  for (let k = 0; k < n; k++) {
    const a1 = theta + k * step;
    const a2 = a1 + step;
    const [c1, s1, c2, s2] = [Math.cos(a1), Math.sin(a1), Math.cos(a2), Math.sin(a2)];
    const p1 = at(c1 - t * s1, s1 + t * c1);
    const p2 = at(c2 + t * s2, s2 - t * c2);
    const end = k === n - 1 ? [x2, y2] : at(c2, s2);
    out.push([...p1, ...p2, ...end]);
  }
  return out;
}

/**
 * `d` as absolute M, L, C and Z segments on the 24-unit box, each `[letter, numbers]`. Every piece
 * ends in a Z, as a fill closes it whether or not the mark's own path says so.
 */
export function absolute(d) {
  const out = [];
  const close = () => {
    if (out.length > 0 && out.at(-1)[0] !== "Z") out.push(["Z", []]);
  };
  let [x, y] = [0, 0];
  let [sx, sy] = [0, 0];
  let last = null;
  for (const [command, n] of parse(d)) {
    const rel = command === command.toLowerCase();
    const upper = command.toUpperCase();
    const ox = rel ? x : 0;
    const oy = rel ? y : 0;
    switch (upper) {
      case "M":
        close();
        [x, y] = [ox + n[0], oy + n[1]];
        [sx, sy] = [x, y];
        out.push(["M", [x, y]]);
        last = null;
        break;
      case "L":
        [x, y] = [ox + n[0], oy + n[1]];
        out.push(["L", [x, y]]);
        last = null;
        break;
      case "H":
        x = (rel ? x : 0) + n[0];
        out.push(["L", [x, y]]);
        last = null;
        break;
      case "V":
        y = (rel ? y : 0) + n[0];
        out.push(["L", [x, y]]);
        last = null;
        break;
      case "C": {
        const c = [ox + n[0], oy + n[1], ox + n[2], oy + n[3], ox + n[4], oy + n[5]];
        out.push(["C", c]);
        [x, y] = [c[4], c[5]];
        last = { kind: "C", cx: c[2], cy: c[3] };
        break;
      }
      case "S": {
        const [r1x, r1y] = last?.kind === "C" ? [2 * x - last.cx, 2 * y - last.cy] : [x, y];
        const c = [r1x, r1y, ox + n[0], oy + n[1], ox + n[2], oy + n[3]];
        out.push(["C", c]);
        [x, y] = [c[4], c[5]];
        last = { kind: "C", cx: c[2], cy: c[3] };
        break;
      }
      case "Q":
      case "T": {
        const [qx, qy] =
          upper === "Q"
            ? [ox + n[0], oy + n[1]]
            : last?.kind === "Q"
              ? [2 * x - last.cx, 2 * y - last.cy]
              : [x, y];
        const [ex, ey] = upper === "Q" ? [ox + n[2], oy + n[3]] : [ox + n[0], oy + n[1]];
        // A quadratic is the cubic with its controls two thirds of the way to the quadratic's.
        const c = [x + (2 / 3) * (qx - x), y + (2 / 3) * (qy - y), ex + (2 / 3) * (qx - ex), ey + (2 / 3) * (qy - ey), ex, ey];
        out.push(["C", c]);
        [x, y] = [ex, ey];
        last = { kind: "Q", cx: qx, cy: qy };
        break;
      }
      case "A": {
        const [ex, ey] = [ox + n[5], oy + n[6]];
        for (const c of arc(x, y, n[0], n[1], n[2], n[3], n[4], ex, ey)) out.push(["C", c]);
        [x, y] = [ex, ey];
        last = null;
        break;
      }
      case "Z":
        out.push(["Z", []]);
        [x, y] = [sx, sy];
        last = null;
        break;
      default:
        throw new Error(`a command this does not read: ${command}`);
    }
  }
  close();
  return out;
}

/** The segments written on the 256-unit box, two decimals, one letter per segment. */
export function written(segments) {
  const f = (v) => {
    const s = (v * BOX).toFixed(2);
    return s === "-0.00" ? "0.00" : s;
  };
  return segments
    .map(([letter, n]) => {
      const pairs = [];
      for (let k = 0; k < n.length; k += 2) pairs.push(`${f(n[k])},${f(n[k + 1])}`);
      return `${letter}${pairs.join(" ")}`;
    })
    .join("");
}

/** The Rust table for the package unpacked at `dir`. */
export function table(dir) {
  const pkg = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
  if (pkg.name !== "simple-icons" || pkg.version !== VERSION) {
    throw new Error(`${dir} holds ${pkg.name} ${pkg.version}, not simple-icons ${VERSION}`);
  }
  const data = JSON.parse(readFileSync(join(dir, "data", "simple-icons.json"), "utf8"));
  const icons = Array.isArray(data) ? data : data.icons;
  const rows = ENGINES.map(([id, slug]) => {
    const svg = readFileSync(join(dir, "icons", `${slug}.svg`), "utf8");
    const d = /<path d="([^"]+)"/.exec(svg)?.[1];
    if (!d) throw new Error(`${slug}.svg has no path`);
    const entry = icons.find((icon) => (icon.slug ?? "") === slug);
    if (!entry) throw new Error(`${slug} is not in the package's data`);
    if (entry.license) throw new Error(`${slug} carries a licence of its own: ${JSON.stringify(entry.license)}`);
    return { id, slug, title: entry.title, hex: entry.hex, path: written(absolute(d)) };
  });
  const lines = [
    `//! The search engines' marks, from Simple Icons ${VERSION} (CC0-1.0); each mark is its owner's`,
    "//! trademark (`resources/NOTICE`). Each is a path on the 256-unit box in absolute M, L, C and Z",
    "//! commands, and the brand's colour as Simple Icons gives it.",
    "//!",
    "//! Written by `scripts/vendor-engine-marks.mjs`; never edited by hand.",
    "",
    "/// One engine's mark.",
    "#[derive(Clone, Copy, Debug, PartialEq, Eq)]",
    "pub struct EngineMark {",
    "    /// The engine's id in `websearch::ENGINES`, and Simple Icons' slug and title for its mark.",
    "    pub id: &'static str,",
    "    pub slug: &'static str,",
    "    pub title: &'static str,",
    "    /// The brand's colour, `0xRRGGBB`.",
    "    pub colour: u32,",
    "    pub path: &'static str,",
    "}",
    "",
    "/// The version of Simple Icons the marks were taken from.",
    `pub const VERSION: &str = "${VERSION}";`,
    "",
    "/// Every engine Simple Icons has a mark for, in `websearch::ENGINES`' order.",
    "pub const MARKS: &[EngineMark] = &[",
    ...rows.flatMap((r) => [
      "    EngineMark {",
      `        id: "${r.id}",`,
      `        slug: "${r.slug}",`,
      `        title: "${r.title}",`,
      `        colour: 0x${r.hex.toLowerCase()},`,
      `        path: "${r.path}",`,
      "    },",
    ]),
    "];",
    "",
    "/// The mark of the engine `id`, if Simple Icons has one.",
    "pub fn mark(id: &str) -> Option<&'static EngineMark> {",
    "    MARKS.iter().find(|mark| mark.id == id)",
    "}",
    "",
  ];
  return lines.join("\n");
}

if (process.argv[1] && resolve(process.argv[1]) === resolve(import.meta.filename)) {
  const dir = process.argv[2];
  if (!dir) {
    console.error("usage: node scripts/vendor-engine-marks.mjs <the unpacked simple-icons package folder>");
    process.exit(2);
  }
  writeFileSync(OUT, table(resolve(dir)));
  console.log(`vendor-engine-marks: wrote ${OUT} from simple-icons ${VERSION} (${ENGINES.length} marks)`);
}
