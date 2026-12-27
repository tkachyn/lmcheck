// Installs the packed packages in an empty folder and checks two live servers from there.
// Needs `cargo build --release` and `tests/kit/setup.sh` to have run. LMCHECK_PROGRAM can name another program.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, test } from "node:test";
import { fileURLToPath } from "node:url";

const isWindows = process.platform === "win32";
const root = fileURLToPath(new URL("../../../", import.meta.url));
const kit = process.env.LMCHECK_KIT ?? join(root, ".kit");
const program = process.env.LMCHECK_PROGRAM ?? join(root, "target/release", isWindows ? "lmcheck.exe" : "lmcheck");
const folder = mkdtempSync(join(tmpdir(), "lmcheck-"));
const app = join(folder, "app");

/** npm is a script on Windows, so it is started through Node instead of a shell. */
function npm(args, cwd) {
  assert.ok(process.env.npm_execpath, "run this test with npm run test:installed");
  return execFileSync(process.execPath, [process.env.npm_execpath, ...args], { cwd, encoding: "utf8" });
}

function pack(source) {
  const [{ filename }] = JSON.parse(npm(["pack", "--json", "--pack-destination", folder], source));
  return join(folder, filename);
}

before(() => {
  const here = fileURLToPath(new URL("..", import.meta.url));
  const platform = join(folder, "platform");
  const script = join(here, "scripts/platform-package.mjs");
  execFileSync(process.execPath, [script, `${process.platform}-${process.arch}`, program, platform]);
  const packages = [pack(platform), pack(here)];
  mkdirSync(app);
  writeFileSync(join(app, "package.json"), '{ "private": true, "type": "module" }');
  npm(["install", "--ignore-scripts", "--no-audit", "--no-fund", ...packages], app);
  writeFileSync(
    join(app, "check.js"),
    'import { check } from "lmcheck";\nconsole.log(JSON.stringify(await check({ url: process.argv[2] })));\n',
  );
});

after(() => rmSync(folder, { recursive: true, force: true, maxRetries: 5 }));

async function freePort() {
  const server = createServer().listen(0, "127.0.0.1");
  await new Promise((resolve) => server.once("listening", resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}

/** Runs the installed package against a live server with these extra arguments. */
async function checkInstalled(extra) {
  const bin = join(kit, "build/bin");
  const candidates = ["llama-server", "llama-server.exe", "Release/llama-server.exe"].map((name) => join(bin, name));
  const file = candidates.find((path) => existsSync(path));
  assert.ok(file, `no llama-server in ${bin}; run tests/kit/setup.sh`);
  const port = await freePort();
  const args = ["-m", join(kit, "tiny.gguf"), "--host", "127.0.0.1", "--port", `${port}`, "-c", "8192", "--jinja"];
  const server = spawn(file, [...args, ...extra], { stdio: "ignore" });
  let isRunning = true;
  const ended = new Promise((resolve) => server.once("exit", resolve)).then(() => (isRunning = false));
  const url = `http://127.0.0.1:${port}`;
  try {
    const limit = Date.now() + 60_000;
    while (!(await fetch(`${url}/health`).then(({ ok }) => ok, () => false))) {
      assert.ok(isRunning && Date.now() < limit, "llama-server did not start");
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
    return JSON.parse(execFileSync(process.execPath, ["check.js", url], { cwd: app, encoding: "utf8" }));
  } finally {
    server.kill();
    await ended;
  }
}

test("finds the fault in a template without tools", async () => {
  const template = join(kit, "llama.cpp/models/templates/HuggingFaceTB-SmolLM3-3B.jinja");
  const report = await checkInstalled(["--chat-template-file", template]);
  assert.deepEqual(report.findings.map(({ id }) => id), ["tools-not-rendered", "second-system-message"]);
});

test("finds nothing on a healthy server", async () => {
  const report = await checkInstalled([]);
  assert.deepEqual(report.findings, []);
  assert.equal(report.error, null);
  assert.ok(report.passed.includes("tools-not-rendered"));
});

test("installs the command as well", () => {
  const output = npm(["exec", "--offline", "--", "lmcheck", "--version"], app);
  assert.match(output, /^lmcheck \d+\.\d+\.\d+/);
});
