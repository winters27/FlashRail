/**
 * Runs every stage of `npm run verify` and names all that failed, where `verify` itself stops at
 * the first. A build agent's run costs most of an hour, so one run has to say everything.
 *
 * The stages are read from `verify` in package.json, never listed here.
 *
 * Run: node scripts/verify-every-stage.mjs
 */
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";

const root = resolve(import.meta.dirname, "..");
const stages = JSON.parse(readFileSync(join(root, "package.json"), "utf8")).scripts.verify.split(" && ");
const failed = [];
for (const stage of stages) {
  console.log(`\n::group::${stage}`);
  const { status } = spawnSync(stage, { cwd: root, stdio: "inherit", shell: true });
  console.log("::endgroup::");
  console.log(`${status === 0 ? "passed" : "FAILED"}: ${stage}`);
  if (status !== 0) failed.push(stage);
}
if (failed.length || stages.length < 2) {
  console.error(`::error::${failed.length} of ${stages.length} stages failed: ${failed.join(", ")}`);
  process.exit(1);
}
