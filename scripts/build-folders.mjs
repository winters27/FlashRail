/**
 * Makes the two folders ort-sys's build script links `DirectML.dll` into.
 *
 * It finds them by counting folders up from its own, and since Cargo 1.100 the count ends at
 * `target/<profile>/build`, where nothing makes `deps` and `examples`. Without them a first build
 * stops on any PC that allows symbolic links, which Windows' Developer Mode does.
 */
import { mkdirSync } from "node:fs";
import { join, resolve } from "node:path";

const target = resolve(import.meta.dirname, "..", "target");
for (const profile of ["debug", "release"]) {
  for (const folder of ["deps", "examples"]) mkdirSync(join(target, profile, "build", folder), { recursive: true });
}
