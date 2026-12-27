// Writes src/report.ts from the published JSON schema. With --check, fails if the file is out of date.
import { readFileSync, writeFileSync } from "node:fs";
import { compile } from "json-schema-to-typescript";

const schema = JSON.parse(readFileSync(new URL("../../../schema/report.v1.json", import.meta.url), "utf8"));
const target = new URL("../src/report.ts", import.meta.url);
const types = await compile(schema, "Report", {
  additionalProperties: false,
  bannerComment: "// Generated from schema/report.v1.json by scripts/report-types.mjs.",
  format: true,
  style: { printWidth: 120 },
});

if (process.argv.includes("--check")) {
  const current = readFileSync(target, "utf8").replaceAll("\r\n", "\n");
  if (current !== types) {
    console.error("src/report.ts is out of date: run npm run types");
    process.exitCode = 1;
  }
} else {
  writeFileSync(target, types);
}
