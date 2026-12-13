/**
 * Writes `latest.json`, which an installed copy reads to learn there is a newer one.
 *
 *     node scripts/release-manifest.mjs <version> <setup url> <signature file> <notes file>
 */
import { readFileSync } from "node:fs";

const [version, url, signature, notes] = process.argv.slice(2);
if (!notes) {
  console.error("usage: node scripts/release-manifest.mjs <version> <setup url> <signature file> <notes file>");
  process.exit(2);
}

const manifest = {
  version,
  notes: readFileSync(notes, "utf8").trim(),
  pub_date: new Date().toISOString(),
  platforms: { "windows-x86_64": { signature: readFileSync(signature, "utf8").trim(), url } },
};
console.log(JSON.stringify(manifest, null, 2));
