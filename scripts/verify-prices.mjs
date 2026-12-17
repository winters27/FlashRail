/**
 * The prices and plan facts FlashRail shows were read recently.
 *
 * Every `pub const <NAME>_CHECKED: &str = "YYYY-MM-DD";` in the price table and the plan tables may
 * be at most 90 days old, except `NO_LONGER_SOLD_CHECKED`: the block of models their providers no
 * longer sell, kept so old model ids still price. A stale constant fails with its file, name and
 * age: re-read that provider's published prices or plans, update the rows, then move the date. A
 * file with no such constant fails too, so a renamed pattern cannot pass by matching nothing.
 *
 * Run: node scripts/verify-prices.mjs            (release checklist)
 *      node scripts/verify-prices.mjs --self-test (inside `npm run verify`)
 *      node scripts/verify-prices.mjs --today 2027-03-20
 */
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const FILES = [
  "crates/flashrail-core/src/ai/pricing.rs",
  "crates/flashrail-core/src/ai/catalog/plans.rs",
  "crates/flashrail-core/src/ai/catalog/effort.rs",
];
const MAX_DAYS = 90;
const SKIPPED = new Set(["NO_LONGER_SOLD_CHECKED"]);
const CHECKED = /pub const ([A-Z0-9_]+_CHECKED): &str = "(\d{4}-\d{2}-\d{2})";/g;
const DAY_MS = 86_400_000;

export function localToday(now = new Date()) {
  const pad = (n) => String(n).padStart(2, "0");
  return `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
}

export function problems(text, today, file) {
  const found = [...text.matchAll(CHECKED)];
  if (found.length === 0) return [`${file}: no _CHECKED constant found`];
  const stale = [];
  for (const [, name, date] of found) {
    if (SKIPPED.has(name)) continue;
    const days = Math.round((Date.parse(today) - Date.parse(date)) / DAY_MS);
    if (days > MAX_DAYS) stale.push(`${file}: ${name} is ${date}, ${days} days old (limit ${MAX_DAYS})`);
  }
  return stale;
}

function selfTest() {
  const today = "2027-03-20";
  const sample = (name, date) => `pub const ${name}: &str = "${date}";\n`;
  const cases = [
    ["fresh block passes", sample("GOOGLE_CHECKED", "2027-03-01"), 0],
    ["block 90 days old passes", sample("GOOGLE_CHECKED", "2026-12-20"), 0],
    ["stale block fails", sample("OPENAI_CHECKED", "2026-12-16"), 1],
    ["no-longer-sold block is skipped", sample("NO_LONGER_SOLD_CHECKED", "2025-01-01"), 0],
    ["one stale among fresh fails once", sample("XAI_CHECKED", "2027-03-01") + sample("ANTHROPIC_CHECKED", "2026-09-05"), 1],
    ["a file with no constant fails", "pub const RATE: f64 = 1.0;\n", 1],
  ];
  let failed = 0;
  for (const [what, text, expected] of cases) {
    const got = problems(text, today, "sample.rs").length;
    if (got !== expected) {
      failed += 1;
      console.error(`verify-prices self-test: ${what}: expected ${expected} problem(s), got ${got}`);
    }
  }
  if (failed) process.exit(1);
  console.log(`verify-prices self-test: ${cases.length} cases pass`);
}

function main(argv) {
  if (argv.includes("--self-test")) return selfTest();
  const at = argv.indexOf("--today");
  const today = at >= 0 ? argv[at + 1] : localToday();
  const all = FILES.flatMap((file) => problems(readFileSync(join(ROOT, file), "utf8"), today, file));
  if (all.length) {
    for (const line of all) console.error(line);
    console.error("Re-read the provider's published prices or plans, update the rows, then move the date.");
    process.exit(1);
  }
  console.log(`verify-prices: every price and plan block was checked within ${MAX_DAYS} days of ${today}`);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) main(process.argv.slice(2));
