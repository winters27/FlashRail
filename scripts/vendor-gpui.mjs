// The vendored crates: generated, pinned by hashes, checked.
//
// `vendor/gpui-pre` and `vendor/gpui-pre-windows` (recorded in `vendor/gpui.json`, hunks
// `H*.hunks`), `vendor/notify` (recorded in `vendor/notify.json`, hunks `N*.hunks`) and
// `vendor/accesskit_windows` (recorded in `vendor/accesskit.json`, hunks `A*.hunks`) are the
// exact `.crate` files from crates.io plus Flashrail's hunks in `vendor/hunks/`. Nothing under
// `vendor/<crate>/` is edited by hand: change a hunk file and run this script, which rewrites
// the trees and their records.
//
//   node scripts/vendor-gpui.mjs            download, check each .crate against the sparse
//                                           index's cksum, extract, apply the hunks, write the
//                                           trees and vendor/gpui.json
//   node scripts/vendor-gpui.mjs --offline  no network: the trees equal the record, every
//                                           patched file undoes to its pristine hash, every
//                                           hunk's old text occurs exactly once where it is
//                                           applied, and the hunk files equal the record
//   node scripts/vendor-gpui.mjs --check    downloads again and compares everything with the
//                                           record, so a forged gpui.json cannot pass
//
// With `[patch.crates-io]` pointing at these folders cargo never downloads the registry copy,
// so the record is the only thing a fresh clone or CI can compare against.
//
// Files under an `OMIT` folder (GPUI's `examples/`, about 5 MB, never built: cargo builds no
// dependency's examples) are recorded with their pristine hash and `omitted`, and are not
// written. `--check` still compares them with the registry copy; `--offline` holds the tree to
// the files that are written. A hunk may not touch an omitted file.

import { createHash } from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import zlib from 'node:zlib';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const VENDOR = path.join(ROOT, 'vendor');
const HUNKS = path.join(VENDOR, 'hunks');
// Each set of vendored crates has its own record, so changing one set never moves another's
// hash (the keystroke fixtures record vendor/gpui.json's).
const SETS = [
  {
    record: 'gpui.json',
    crates: [
      { name: 'gpui-pre', version: '0.3.12' },
      { name: 'gpui-pre-windows', version: '0.3.12' },
    ],
    order: ['H1', 'H2', 'H3', 'H4', 'H5', 'H6', 'H8', 'H9', 'H10', 'H11', 'H12', 'H13', 'H14', 'H15', 'H16', 'H17', 'H18', 'H19'],
  },
  {
    record: 'notify.json',
    crates: [{ name: 'notify', version: '8.2.0' }],
    order: ['N1', 'N2'],
  },
  {
    record: 'accesskit.json',
    crates: [{ name: 'accesskit_windows', version: '0.34.0' }],
    order: ['A1'],
  },
];
const recordOf = (set) => path.join(VENDOR, set.record);
const GITATTRIBUTES_LINE = 'vendor/** -text';
const OMIT = ['examples/'];
const omitted = (file) => OMIT.some((folder) => file.startsWith(folder));

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const occurrences = (text, needle) => {
  let count = 0;
  for (let at = text.indexOf(needle); at !== -1; at = text.indexOf(needle, at + 1)) count++;
  return count;
};
const fail = (message) => {
  console.error(`vendor-gpui: ${message}`);
  process.exit(1);
};

function indexPath(name) {
  if (name.length <= 2) return `${name.length}/${name}`;
  if (name.length === 3) return `3/${name[0]}/${name}`;
  return `${name.slice(0, 2)}/${name.slice(2, 4)}/${name}`;
}

async function download(crate) {
  const indexUrl = `https://index.crates.io/${indexPath(crate.name)}`;
  const index = await fetch(indexUrl);
  if (!index.ok) fail(`${indexUrl} answered ${index.status}`);
  const entry = (await index.text())
    .split('\n')
    .filter(Boolean)
    .map((line) => JSON.parse(line))
    .find((line) => line.vers === crate.version);
  if (!entry) fail(`${crate.name} ${crate.version} is not in the sparse index`);
  const crateUrl = `https://static.crates.io/crates/${crate.name}/${crate.name}-${crate.version}.crate`;
  const response = await fetch(crateUrl);
  if (!response.ok) fail(`${crateUrl} answered ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  const digest = sha256(bytes);
  if (digest !== entry.cksum) {
    fail(`${crate.name} ${crate.version}: .crate sha256 ${digest} is not the index cksum ${entry.cksum}`);
  }
  return { bytes, digest };
}

// A .crate is a gzip'd ustar archive whose entries all sit under `<name>-<version>/`.
function untar(gzipped, prefix) {
  const tar = zlib.gunzipSync(gzipped);
  const files = new Map();
  let offset = 0;
  let longName = null;
  let paxPath = null;
  const field = (block, start, length) => {
    const raw = block.subarray(start, start + length);
    const end = raw.indexOf(0);
    return raw.subarray(0, end === -1 ? length : end).toString('utf8');
  };
  while (offset + 512 <= tar.length) {
    const header = tar.subarray(offset, offset + 512);
    if (header.every((byte) => byte === 0)) break;
    const size = parseInt(field(header, 124, 12).trim() || '0', 8);
    const type = String.fromCharCode(header[156] || 48);
    const body = tar.subarray(offset + 512, offset + 512 + size);
    offset += 512 + Math.ceil(size / 512) * 512;
    if (type === 'L') {
      longName = body.toString('utf8').replace(/\0+$/, '');
      continue;
    }
    if (type === 'x') {
      for (const record of body.toString('utf8').split('\n')) {
        const match = /^\d+ path=(.*)$/.exec(record);
        if (match) paxPath = match[1];
      }
      continue;
    }
    if (type === 'g') continue;
    let name = longName ?? paxPath;
    if (!name) {
      const ustarPrefix = field(header, 345, 155);
      name = (ustarPrefix ? `${ustarPrefix}/` : '') + field(header, 0, 100);
    }
    longName = null;
    paxPath = null;
    if (type === '5') continue;
    if (type !== '0' && type !== '\0') fail(`${name}: unsupported tar entry type ${JSON.stringify(type)}`);
    if (!name.startsWith(`${prefix}/`)) fail(`${name} is outside ${prefix}/`);
    files.set(name.slice(prefix.length + 1), Buffer.from(body));
  }
  if (files.size === 0) fail(`${prefix}: the archive holds no files`);
  return files;
}

// Hunk files: `@@@ crate=<c> file=<f>` then `<<<<<<< old`, the old lines, `=======`, the new
// lines, `>>>>>>> new`; or `+++ crate=<c> file=<f>`, the whole new file, `>>>>>>> end`.
// Outside a block, blank lines and lines starting `#` are comments.
function readHunks(set) {
  const hunks = [];
  for (const id of set.order) {
    const file = path.join(HUNKS, `${id}.hunks`);
    if (!fs.existsSync(file)) fail(`missing ${path.relative(ROOT, file)}`);
    const text = fs.readFileSync(file, 'utf8');
    if (text.includes('\r')) fail(`${path.relative(ROOT, file)} has a carriage return; hunk files are LF`);
    const lines = text.split('\n');
    if (lines.at(-1) === '') lines.pop();
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (line === '' || line.startsWith('#')) continue;
      const replace = /^@@@ crate=(\S+) file=(\S+)$/.exec(line);
      const add = /^\+\+\+ crate=(\S+) file=(\S+)$/.exec(line);
      if (replace) {
        if (lines[++i] !== '<<<<<<< old') fail(`${id}.hunks line ${i + 1}: expected <<<<<<< old`);
        const old = [];
        while (++i < lines.length && lines[i] !== '=======') old.push(lines[i]);
        const neu = [];
        while (++i < lines.length && lines[i] !== '>>>>>>> new') neu.push(lines[i]);
        if (i >= lines.length) fail(`${id}.hunks: a block for ${replace[2]} never ends`);
        const join = (list) => list.map((l) => `${l}\n`).join('');
        hunks.push({ id, crate: replace[1], file: replace[2], kind: 'replace', old: join(old), new: join(neu) });
      } else if (add) {
        const content = [];
        while (++i < lines.length && lines[i] !== '>>>>>>> end') content.push(lines[i]);
        if (i >= lines.length) fail(`${id}.hunks: the new file ${add[2]} never ends`);
        hunks.push({ id, crate: add[1], file: add[2], kind: 'add', content: content.map((l) => `${l}\n`).join('') });
      } else {
        fail(`${id}.hunks line ${i + 1}: unexpected ${JSON.stringify(line)}`);
      }
    }
  }
  return hunks;
}

function header(file, ids, set) {
  const comment = file.endsWith('.toml') ? '#' : '//';
  return `${comment} Modified for Flashrail: ${ids.join(', ')}. Pristine and patched hashes are in vendor/${set.record}.\n`;
}

// Applies the hunks of one crate to its pristine files. Returns the patched texts by file,
// failing unless each old text occurs exactly once at the moment it is applied.
function applyHunks(crate, pristine, hunks, set) {
  const texts = new Map();
  const ids = new Map();
  for (const hunk of hunks.filter((h) => h.crate === crate)) {
    if (omitted(hunk.file)) fail(`${hunk.id}: ${crate}/${hunk.file} is in an omitted folder (${OMIT.join(', ')})`);
    if (hunk.kind === 'add') {
      if (pristine.has(hunk.file) || texts.has(hunk.file)) fail(`${hunk.id}: ${crate}/${hunk.file} already exists`);
      texts.set(hunk.file, hunk.content);
      continue;
    }
    if (!pristine.has(hunk.file)) fail(`${hunk.id}: ${crate}/${hunk.file} is not in the crate`);
    const current = texts.get(hunk.file) ?? pristine.get(hunk.file).toString('utf8');
    const found = occurrences(current, hunk.old);
    if (found !== 1) fail(`${hunk.id}: its old text occurs ${found} times in ${crate}/${hunk.file}, not once`);
    texts.set(hunk.file, current.replace(hunk.old, () => hunk.new));
    if (!ids.has(hunk.file)) ids.set(hunk.file, []);
    if (!ids.get(hunk.file).includes(hunk.id)) ids.get(hunk.file).push(hunk.id);
  }
  for (const [file, list] of ids) texts.set(file, header(file, list, set) + texts.get(file));
  return { texts, ids };
}

// Undoes the hunks of one patched file, last first. Fails unless the header is there and each
// new text occurs exactly once when it is undone.
function undoHunks(crate, file, patched, hunks, set) {
  const mine = hunks.filter((h) => h.crate === crate && h.file === file && h.kind === 'replace');
  const ids = [...new Set(mine.map((h) => h.id))];
  const first = header(file, ids, set);
  if (!patched.startsWith(first)) fail(`${crate}/${file} does not start with its "Modified for Flashrail" line`);
  let text = patched.slice(first.length);
  for (const hunk of [...mine].reverse()) {
    const found = occurrences(text, hunk.new);
    if (found !== 1) fail(`${hunk.id}: its new text occurs ${found} times in ${crate}/${file} when undone`);
    text = text.replace(hunk.new, () => hunk.old);
  }
  return text;
}

function listTree(dir) {
  const out = [];
  const walk = (at) => {
    for (const entry of fs.readdirSync(at, { withFileTypes: true })) {
      const full = path.join(at, entry.name);
      if (entry.isDirectory()) walk(full);
      else out.push(path.relative(dir, full).replaceAll('\\', '/'));
    }
  };
  walk(dir);
  return out.sort();
}

function checkGitattributes() {
  const file = path.join(ROOT, '.gitattributes');
  const lines = fs.existsSync(file) ? fs.readFileSync(file, 'utf8').split(/\r?\n/) : [];
  if (!lines.includes(GITATTRIBUTES_LINE)) fail(`.gitattributes lacks the line "${GITATTRIBUTES_LINE}"`);
}

async function generate(set) {
  checkGitattributes();
  const RECORD = recordOf(set);
  const hunks = readHunks(set);
  const record = { format: 1, note: 'Written by scripts/vendor-gpui.mjs. Never edit by hand.', order: set.order, crates: [], hunks };
  for (const crate of set.crates) {
    const { bytes, digest } = await download(crate);
    const pristine = untar(bytes, `${crate.name}-${crate.version}`);
    const { texts } = applyHunks(crate.name, pristine, hunks, set);
    const target = path.join(VENDOR, crate.name);
    fs.rmSync(target, { recursive: true, force: true });
    const files = {};
    for (const [file, content] of pristine) {
      if (omitted(file)) {
        files[file] = { pristine: sha256(content), omitted: true };
        continue;
      }
      const out = texts.has(file) ? Buffer.from(texts.get(file), 'utf8') : content;
      fs.mkdirSync(path.dirname(path.join(target, file)), { recursive: true });
      fs.writeFileSync(path.join(target, file), out);
      files[file] = texts.has(file) ? { pristine: sha256(content), patched: sha256(out) } : { pristine: sha256(content) };
    }
    for (const [file, text] of texts) {
      if (pristine.has(file)) continue;
      const out = Buffer.from(text, 'utf8');
      fs.mkdirSync(path.dirname(path.join(target, file)), { recursive: true });
      fs.writeFileSync(path.join(target, file), out);
      files[file] = { pristine: null, patched: sha256(out) };
    }
    const sorted = Object.fromEntries(Object.entries(files).sort(([a], [b]) => (a < b ? -1 : 1)));
    const left = Object.values(sorted).filter((e) => e.omitted).length;
    record.crates.push({ name: crate.name, version: crate.version, crateSha256: digest, omitted: OMIT, fileCount: Object.keys(sorted).length, files: sorted });
    console.log(`vendor-gpui: ${crate.name} ${crate.version}: ${pristine.size} files, ${left} omitted, ${texts.size} patched or added`);
  }
  fs.writeFileSync(RECORD, `${JSON.stringify(record, null, 2)}\n`);
  console.log(`vendor-gpui: wrote ${path.relative(ROOT, RECORD)} with ${hunks.length} hunks`);
}

function offline(set) {
  checkGitattributes();
  const RECORD = recordOf(set);
  if (!fs.existsSync(RECORD)) fail(`vendor/${set.record} is missing; run node scripts/vendor-gpui.mjs`);
  const record = JSON.parse(fs.readFileSync(RECORD, 'utf8'));
  const hunks = readHunks(set);
  if (JSON.stringify(hunks) !== JSON.stringify(record.hunks)) {
    fail(`vendor/hunks/*.hunks differ from vendor/${set.record}; run node scripts/vendor-gpui.mjs`);
  }
  const named = record.crates.map((one) => `${one.name} ${one.version}`).join(', ');
  const wanted = set.crates.map((one) => `${one.name} ${one.version}`).join(', ');
  if (named !== wanted) fail(`vendor/${set.record} records ${named}, the script ${wanted}`);
  let compared = 0;
  for (const crate of record.crates) {
    const target = path.join(VENDOR, crate.name);
    const onDisk = listTree(target);
    const all = Object.keys(crate.files);
    if (all.length === 0 || all.length !== crate.fileCount) fail(`${crate.name}: the record lists ${all.length} files, fileCount says ${crate.fileCount}`);
    if (JSON.stringify(crate.omitted ?? []) !== JSON.stringify(OMIT)) fail(`${crate.name}: the record omits ${JSON.stringify(crate.omitted ?? [])}, the script ${JSON.stringify(OMIT)}`);
    for (const [file, entry] of Object.entries(crate.files)) {
      if (Boolean(entry.omitted) !== omitted(file)) fail(`${crate.name}/${file}: marked ${entry.omitted ? 'omitted' : 'written'} against OMIT`);
    }
    const recorded = all.filter((f) => !crate.files[f].omitted).sort();
    const missing = recorded.filter((f) => !onDisk.includes(f));
    const extra = onDisk.filter((f) => !recorded.includes(f));
    if (missing.length || extra.length) fail(`${crate.name}: missing ${JSON.stringify(missing)}, unexpected ${JSON.stringify(extra)}`);
    const pristine = new Map();
    for (const file of recorded) {
      const bytes = fs.readFileSync(path.join(target, file));
      const entry = crate.files[file];
      const want = entry.patched ?? entry.pristine;
      if (sha256(bytes) !== want) fail(`${crate.name}/${file}: sha256 ${sha256(bytes)} is not the recorded ${want}`);
      if (entry.patched && entry.pristine) {
        const undone = Buffer.from(undoHunks(crate.name, file, bytes.toString('utf8'), hunks, set), 'utf8');
        if (sha256(undone) !== entry.pristine) fail(`${crate.name}/${file}: undoing its hunks does not give the pristine hash`);
        pristine.set(file, undone);
      } else if (entry.pristine) {
        pristine.set(file, bytes);
      }
      compared++;
    }
    // Forward again from the reconstructed pristine files: each old occurs exactly once.
    const { texts } = applyHunks(crate.name, pristine, hunks, set);
    for (const [file, text] of texts) {
      if (sha256(Buffer.from(text, 'utf8')) !== crate.files[file].patched) fail(`${crate.name}/${file}: re-applying the hunks does not give the patched hash`);
    }
  }
  if (compared === 0) fail('compared no files');
  console.log(`vendor-gpui --offline: ${compared} files and ${hunks.length} hunks match vendor/${set.record}`);
}

async function check(set) {
  offline(set);
  const record = JSON.parse(fs.readFileSync(recordOf(set), 'utf8'));
  for (const crate of record.crates) {
    const { bytes, digest } = await download(crate);
    if (digest !== crate.crateSha256) fail(`${crate.name}: the downloaded .crate is ${digest}, the record says ${crate.crateSha256}`);
    const pristine = untar(bytes, `${crate.name}-${crate.version}`);
    for (const [file, content] of pristine) {
      if (crate.files[file]?.pristine !== sha256(content)) fail(`${crate.name}/${file}: the registry copy does not match the record`);
    }
    const recordedPristine = Object.entries(crate.files).filter(([, e]) => e.pristine).length;
    if (recordedPristine !== pristine.size) fail(`${crate.name}: the registry copy has ${pristine.size} files, the record ${recordedPristine}`);
  }
  console.log(`vendor-gpui --check: the registry copies match vendor/${set.record}`);
}

// `node scripts/vendor-gpui.mjs [mode] [record]` (`--write` is the mode of no argument): with a
// record's file name (`accesskit.json`) only that set is written or checked, so the other sets' trees keep their modification times
// and cargo does not build them again.
const mode = process.argv[2];
const only = process.argv[3];
if (only && !SETS.some((set) => set.record === only)) fail(`no set is recorded in ${only}`);
for (const set of SETS) {
  if (only && set.record !== only) continue;
  if (mode === '--offline') offline(set);
  else if (mode === '--check') await check(set);
  else if (mode === undefined || mode === '--write') await generate(set);
  else fail(`unknown argument ${mode}`);
}
