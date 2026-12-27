// Creates the package that holds the program for one platform.
// Usage: node scripts/platform-package.mjs <platform, for example linux-x64> <program> <output folder>
import { chmodSync, copyFileSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [platform, program, output] = process.argv.slice(2);
const main = JSON.parse(readFileSync(new URL("../package.json", import.meta.url), "utf8"));
const name = `@lmcheck/${platform}`;
if (!program || !output || !(name in main.optionalDependencies)) {
  console.error("usage: platform-package.mjs <platform> <program> <output folder>");
  console.error(`platforms: ${Object.keys(main.optionalDependencies).map((key) => key.split("/")[1]).join(", ")}`);
  process.exit(1);
}

const [os, cpu] = platform.split("-");
const file = os === "win32" ? "lmcheck.exe" : "lmcheck";
rmSync(output, { recursive: true, force: true });
mkdirSync(join(output, "bin"), { recursive: true });
copyFileSync(program, join(output, "bin", file));
chmodSync(join(output, "bin", file), 0o755);
copyFileSync(new URL("../../../LICENSE", import.meta.url), join(output, "LICENSE"));
writeFileSync(join(output, "README.md"), `# ${name}\n\nThe lmcheck program for ${platform}. Install \`lmcheck\` instead of this package.\n`);
const { version, license, repository } = main;
const manifest = { name, version, description: `The lmcheck program for ${platform}`, license, repository, os: [os], cpu: [cpu], files: ["bin"] };
writeFileSync(join(output, "package.json"), `${JSON.stringify(manifest, null, 2)}\n`);
