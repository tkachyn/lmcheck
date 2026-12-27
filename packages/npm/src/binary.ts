import { createRequire } from "node:module";
import { dirname, join } from "node:path";
import { LmcheckError } from "./error.js";

/** Finds the program in the package for this operating system and processor. */
export function findBinary(): string {
  const platform = `${process.platform}-${process.arch}`;
  const name = `@lmcheck/${platform}`;
  let manifest: string;
  try {
    manifest = createRequire(import.meta.url).resolve(`${name}/package.json`);
  } catch (cause) {
    throw new LmcheckError(
      "not-installed",
      `lmcheck has no program for ${platform}: the package ${name} is not installed. ` +
        "If this platform is supported, install again without leaving out optional dependencies.",
      { cause },
    );
  }
  return join(dirname(manifest), "bin", process.platform === "win32" ? "lmcheck.exe" : "lmcheck");
}
