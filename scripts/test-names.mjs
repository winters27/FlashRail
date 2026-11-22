/**
 * The name of every Rust test, per test binary, compared both ways with the
 * committed record in scripts/test-names.json.
 *
 * A count cannot say which test went missing, and a test binary that quietly
 * stops being built reports no failure at all. So every test executable cargo
 * builds is asked for its own list (`--list`, then `--list --ignored`) and the
 * names are compared with the record: a binary or a name that is missing or
 * unexpected, or one that moved between run and ignored, fails, and each
 * difference is printed.
 *
 *   node scripts/test-names.mjs              compare with the record
 *   node scripts/test-names.mjs --update     rewrite the record from the build
 *   node scripts/test-names.mjs --update --reason "<why>"
 *                                            the same, allowed to drop names;
 *                                            each one is kept under "retired"
 *                                            with the reason
 *   node scripts/test-names.mjs --sizes      each test executable and its PDB
 *   node scripts/test-names.mjs --self-test  only the gate's own cases
 *
 * Every mode but --self-test runs cargo, so it runs through build-slot. The
 * gate's own cases run first in every mode, so a comparison that has stopped
 * telling a difference from a match cannot pass.
 *
 * Doctests are not recorded: the workspace libraries set `doctest = false`.
 */
import { spawnSync } from 'node:child_process';
import { existsSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';

const ROOT = resolve(import.meta.dirname, '..');
const RECORD = join(ROOT, 'scripts', 'test-names.json');
const CARGO_ARGS = ['test', '--workspace', '--locked', '--all-features', '--no-run', '--message-format=json'];
// A library's test target carries its crate types as its kinds (src-tauri's
// is staticlib, cdylib and rlib); every one of them is the same test binary.
const LIB_KINDS = new Set(['lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro']);

function fail(message) {
  console.error(`test-names: ${message}`);
  process.exit(1);
}

// ---- the comparison, pure, so the self-test below can drive it ----

/** Every difference between a recorded binaries map and the current one. */
export function compare(recorded, current) {
  const out = [];
  for (const key of Object.keys(recorded).sort()) {
    if (!(key in current)) {
      out.push(`missing binary ${key} (recorded with ${recorded[key].run.length} run and ${recorded[key].ignored.length} ignored)`);
    }
  }
  for (const key of Object.keys(current).sort()) {
    if (!(key in recorded)) {
      out.push(`unexpected binary ${key} (${current[key].run.length} run, ${current[key].ignored.length} ignored)`);
      continue;
    }
    const r = recorded[key];
    const n = current[key];
    const rRun = new Set(r.run);
    const rIg = new Set(r.ignored);
    const nRun = new Set(n.run);
    const nIg = new Set(n.ignored);
    for (const t of r.run) if (!nRun.has(t)) out.push(nIg.has(t) ? `${key}: ${t} moved from run to ignored` : `${key}: missing ${t}`);
    for (const t of r.ignored) if (!nIg.has(t)) out.push(nRun.has(t) ? `${key}: ${t} moved from ignored to run` : `${key}: missing ignored ${t}`);
    for (const t of n.run) if (!rRun.has(t) && !rIg.has(t)) out.push(`${key}: unexpected ${t}`);
    for (const t of n.ignored) if (!rIg.has(t) && !rRun.has(t)) out.push(`${key}: unexpected ignored ${t}`);
  }
  return out;
}

/** The recorded names an update would take out of the run list or drop outright. */
export function drops(recorded, current) {
  const out = [];
  for (const key of Object.keys(recorded).sort()) {
    const n = current[key];
    for (const t of recorded[key].run) {
      if (!n || !n.run.includes(t)) out.push({ binary: key, name: t, how: n && n.ignored.includes(t) ? 'moved to ignored' : 'dropped' });
    }
    for (const t of recorded[key].ignored) {
      if (!n || !(n.ignored.includes(t) || n.run.includes(t))) out.push({ binary: key, name: t, how: 'dropped' });
    }
  }
  return out;
}

/** Binaries of a package recorded as having no tests yet that now list some. */
export function waitingProblems(current, waiting) {
  const out = [];
  for (const key of Object.keys(current).sort()) {
    const pkg = key.split('/')[0];
    const count = current[key].run.length + current[key].ignored.length;
    if (waiting.has(pkg) && count > 0) {
      out.push(`${key}: ${pkg} is recorded as having no tests yet and this binary lists ${count}; remove ${pkg} from noTestsYet and run --update`);
    }
  }
  return out;
}

/**
 * Names the record's `needs` lists (`{ binary: { name: "what it needs" } }`) that the build does
 * not run: a stale entry would keep a name out of the run count that is not even there.
 */
export function needsProblems(needs, current) {
  const out = [];
  for (const key of Object.keys(needs || {}).sort()) {
    for (const name of Object.keys(needs[key]).sort()) {
      if (!current[key] || !current[key].run.includes(name)) out.push(`needs: ${key}: ${name} is not a name this build runs`);
    }
  }
  return out;
}

/**
 * The run count, and the run names kept out of it because they need something this machine may
 * lack (an input method, say): such a name passes by skipping where the thing is missing, so
 * counting it as run would say more than the run saw.
 */
export function counts(current, needs) {
  let run = 0;
  const needing = [];
  for (const key of Object.keys(current).sort()) {
    const apart = (needs || {})[key] || {};
    for (const name of current[key].run) {
      if (Object.hasOwn(apart, name)) needing.push({ binary: key, name, what: apart[name] });
      else run++;
    }
  }
  return { run, needing };
}

/** The words that say what is counted apart, or none. */
export function apartWords(needing) {
  if (!needing.length) return '';
  return `test-names: ${needing.length} more are listed but need something this machine may lack, and are not counted as run: ${needing.map((n) => `${n.name} (needs ${n.what})`).join(', ')}`;
}

/** The new record an update writes, or the reason it refuses. */
export function planUpdate(record, current, reason) {
  const dropped = drops(record.binaries, current);
  if (dropped.length && !reason) {
    return { error: `--update would drop ${dropped.length} name(s):\n${dropped.map((d) => `  ${d.binary}: ${d.name} (${d.how})`).join('\n')}\ngive --reason "<why>" to keep them under "retired"` };
  }
  const next = structuredClone(record);
  next.binaries = current;
  for (const d of dropped) {
    next.retired.push({ binary: d.binary, name: d.name, reason: d.how === 'dropped' ? reason : `${reason} (moved to ignored)` });
  }
  return { record: next };
}

function selfTest() {
  const rec = { 'p/lib/p': { run: ['a', 'b'], ignored: ['z'] }, 'p/test/t': { run: ['c'], ignored: [] } };
  const same = structuredClone(rec);
  const cases = [
    ['an identical build matches', compare(rec, same).length === 0],
    ['a dropped test fails', compare(rec, { ...same, 'p/lib/p': { run: ['a'], ignored: ['z'] } }).length === 1],
    ['a dropped binary fails', compare(rec, { 'p/lib/p': same['p/lib/p'] }).length === 1],
    ['a test moved to ignored fails', compare(rec, { ...same, 'p/lib/p': { run: ['a'], ignored: ['b', 'z'] } }).some((l) => l.includes('moved from run to ignored'))],
    ['a test moved to run fails', compare(rec, { ...same, 'p/lib/p': { run: ['a', 'b', 'z'], ignored: [] } }).some((l) => l.includes('moved from ignored to run'))],
    ['an unexpected test fails', compare(rec, { ...same, 'p/test/t': { run: ['c', 'd'], ignored: [] } }).length === 1],
    ['an unexpected binary fails', compare(rec, { ...same, 'p/test/u': { run: [], ignored: [] } }).length === 1],
    ['a package waiting for tests may list none', waitingProblems({ 'q/lib/q': { run: [], ignored: [] } }, new Set(['q'])).length === 0],
    ['a package waiting for tests that lists one fails', waitingProblems({ 'q/lib/q': { run: ['x'], ignored: [] } }, new Set(['q'])).length === 1],
    ['an update that drops a name without a reason refuses', 'error' in planUpdate({ binaries: rec, retired: [] }, { 'p/lib/p': same['p/lib/p'] }, null)],
    ['an update with a reason keeps the dropped name under retired', (() => {
      const r = planUpdate({ binaries: rec, retired: [] }, { 'p/lib/p': same['p/lib/p'] }, 'why');
      return r.record && r.record.retired.length === 1 && r.record.retired[0].name === 'c' && r.record.retired[0].reason === 'why';
    })()],
    ['an update that only adds needs no reason', 'record' in planUpdate({ binaries: rec, retired: [] }, { ...same, 'p/test/u': { run: ['e'], ignored: [] } }, null)],
    ['a name that needs something is counted apart from the run', (() => {
      const c = counts(same, { 'p/lib/p': { b: 'an IME' } });
      return c.run === 2 && c.needing.length === 1 && c.needing[0].name === 'b' && c.needing[0].what === 'an IME';
    })()],
    ['with nothing needed every run name counts', counts(same, {}).run === 3 && counts(same, undefined).needing.length === 0],
    ['a needs entry the build does not run fails', needsProblems({ 'p/lib/p': { gone: 'an IME' } }, same).length === 1],
    ['a needs entry the build runs is accepted', needsProblems({ 'p/lib/p': { b: 'an IME' } }, same).length === 0],
    ['what is counted apart is named in the words', apartWords(counts(same, { 'p/lib/p': { b: 'an IME' } }).needing).includes('b (needs an IME)')],
  ];
  let bad = 0;
  for (const [name, ok] of cases) {
    if (!ok) {
      console.error(`test-names self-test FAIL ${name}`);
      bad++;
    }
  }
  if (bad) fail(`${bad} of the gate's own ${cases.length} cases failed, so its answer cannot be trusted`);
  return cases.length;
}

/** Sorts every object's keys, so the record's diff shows only real changes. */
function sorted(v) {
  if (Array.isArray(v)) return v.map(sorted);
  if (v && typeof v === 'object') return Object.fromEntries(Object.keys(v).sort().map((k) => [k, sorted(v[k])]));
  return v;
}

// ---- the build ----

function cargo(args) {
  const r = spawnSync('cargo', args, { cwd: ROOT, encoding: 'utf8', maxBuffer: 1 << 30, stdio: ['ignore', 'pipe', 'inherit'] });
  if (r.error) fail(`cargo ${args.join(' ')}: ${r.error.message}`);
  if (r.status !== 0) fail(`cargo ${args.join(' ')} exited ${r.status}`);
  return r.stdout;
}

function testExecutables() {
  const metaArgs = ['metadata', '--format-version', '1', '--no-deps'];
  const at = CARGO_ARGS.indexOf('--manifest-path');
  if (at >= 0) metaArgs.push('--manifest-path', CARGO_ARGS[at + 1]);
  if (CARGO_ARGS.includes('--locked')) metaArgs.push('--locked');
  const meta = JSON.parse(cargo(metaArgs));
  const nameOf = new Map(meta.packages.map((p) => [p.id, p.name]));
  const exes = new Map();
  for (const line of cargo(CARGO_ARGS).split(/\r?\n/)) {
    if (!line.startsWith('{')) continue;
    let m;
    try {
      m = JSON.parse(line);
    } catch {
      continue;
    }
    if (m.reason !== 'compiler-artifact' || !m.profile || !m.profile.test || !m.executable) continue;
    const pkg = nameOf.get(m.package_id);
    if (!pkg) fail(`cargo built a test executable for ${m.package_id}, which cargo metadata does not list`);
    const kind = m.target.kind.some((k) => LIB_KINDS.has(k)) ? 'lib' : m.target.kind[0];
    const key = `${pkg}/${kind}/${m.target.name}`;
    if (exes.has(key) && exes.get(key).exe !== m.executable) fail(`two executables for ${key}`);
    exes.set(key, { exe: m.executable, cwd: dirname(m.manifest_path) });
  }
  if (exes.size === 0) fail('cargo built no test executable');
  return exes;
}

function list(exe, cwd, ignored) {
  const args = ignored ? ['--list', '--ignored'] : ['--list'];
  const r = spawnSync(exe, args, { cwd, encoding: 'utf8', maxBuffer: 1 << 28 });
  if (r.error) fail(`${exe} ${args.join(' ')}: ${r.error.message}`);
  if (r.status !== 0) fail(`${exe} ${args.join(' ')} exited ${r.status}: ${(r.stderr || '').trim().slice(0, 500)}`);
  const names = [];
  for (const l of r.stdout.split(/\r?\n/)) {
    const x = l.match(/^(.*): (test|bench)$/);
    if (x) names.push(x[1]);
  }
  return names.sort();
}

// ---- the command line ----

const argv = process.argv.slice(2);
const reasonAt = argv.indexOf('--reason');
const reason = reasonAt >= 0 ? argv[reasonAt + 1] : null;
for (let i = 0; i < argv.length; i++) {
  if (reasonAt >= 0 && i === reasonAt + 1) continue;
  if (!['--update', '--sizes', '--self-test', '--reason'].includes(argv[i])) fail(`unknown argument ${argv[i]}`);
}
if (reasonAt >= 0 && (!reason || reason.startsWith('--') || !reason.trim())) fail('--reason needs the reason as its next argument');
const update = argv.includes('--update');
const sizes = argv.includes('--sizes');
if (reason && !update) fail('--reason goes with --update');
if ([update, sizes, argv.includes('--self-test')].filter(Boolean).length > 1) fail('give one of --update, --sizes, --self-test');

const selfCases = selfTest();
if (argv.includes('--self-test')) {
  console.log(`test-names: the gate's own ${selfCases} cases pass`);
  process.exit(0);
}

const exes = testExecutables();

if (sizes) {
  console.log('| Test binary | exe MB | pdb MB |');
  console.log('| --- | --- | --- |');
  let exeTotal = 0;
  let pdbTotal = 0;
  for (const key of [...exes.keys()].sort()) {
    const { exe } = exes.get(key);
    const pdb = exe.replace(/\.exe$/i, '.pdb');
    const e = statSync(exe).size;
    const p = existsSync(pdb) ? statSync(pdb).size : 0;
    exeTotal += e;
    pdbTotal += p;
    console.log(`| ${key} | ${(e / 2 ** 20).toFixed(1)} | ${(p / 2 ** 20).toFixed(1)} |`);
  }
  console.log(`| total, ${exes.size} binaries | ${(exeTotal / 2 ** 20).toFixed(1)} | ${(pdbTotal / 2 ** 20).toFixed(1)} |`);
  process.exit(0);
}

let record = { format: 1, baseline: null, binaries: {}, noTestsYet: {}, outsideBaseline: [], retired: [] };
if (existsSync(RECORD)) {
  try {
    record = JSON.parse(readFileSync(RECORD, 'utf8'));
  } catch (e) {
    fail(`${RECORD} does not parse: ${e.message}`);
  }
  if (record.format !== 1) fail(`${RECORD} has format ${record.format}; this script reads format 1`);
} else if (!update) {
  fail(`${RECORD} does not exist; run node scripts/test-names.mjs --update to make it`);
}

const waiting = new Set(Object.keys(record.noTestsYet || {}));
const current = {};
for (const key of [...exes.keys()].sort()) {
  const { exe, cwd } = exes.get(key);
  const all = list(exe, cwd, false);
  const ignored = list(exe, cwd, true);
  const ig = new Set(ignored);
  current[key] = { run: all.filter((n) => !ig.has(n)), ignored };
}
const problems = waitingProblems(current, waiting);
for (const key of Object.keys(current)) if (waiting.has(key.split('/')[0])) delete current[key];
if (problems.length) {
  for (const p of problems) console.error(`  ${p}`);
  fail(`${problems.length} package(s) recorded with no tests now have tests`);
}

const needProblems = needsProblems(record.needs, current);
if (needProblems.length) {
  for (const p of needProblems) console.error(`  ${p}`);
  fail(`${needProblems.length} entr(ies) of "needs" in scripts/test-names.json name a test this build does not run`);
}
const { run: runCount, needing } = counts(current, record.needs);
const ignoredCount = Object.values(current).reduce((s, v) => s + v.ignored.length, 0);

if (update) {
  const planned = planUpdate(record, current, reason);
  if (planned.error) fail(planned.error);
  writeFileSync(RECORD, JSON.stringify(sorted(planned.record), null, 2) + '\n');
  console.log(`test-names: wrote ${Object.keys(current).length} binaries, ${runCount} run and ${ignoredCount} ignored, to scripts/test-names.json`);
  if (needing.length) console.log(apartWords(needing));
  process.exit(0);
}

const differences = compare(record.binaries, current);
if (differences.length) {
  for (const d of differences) console.error(`  ${d}`);
  fail(`${differences.length} difference(s) from scripts/test-names.json; if the change is meant, run node scripts/test-names.mjs --update (with --reason "<why>" when anything is dropped)`);
}
console.log(`test-names: ${Object.keys(current).length} binaries, ${runCount} run and ${ignoredCount} ignored, as recorded`);
if (needing.length) console.log(apartWords(needing));
