// Tests of the wrapper with the real program. Needs `cargo build` and `npm run build` to have run.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { isDeepStrictEqual } from "node:util";
import { LmcheckError, check } from "../dist/index.js";
import { binaryPath, recording, serve } from "./support.mjs";

const isError = (code) => (error) => error instanceof LmcheckError && error.code === code;

test("all versions are the same", () => {
  const read = (path) => readFileSync(new URL(path, import.meta.url), "utf8");
  const { version, optionalDependencies } = JSON.parse(read("../package.json"));
  assert.ok(read("../../../Cargo.toml").includes(`\nversion = "${version}"`));
  assert.ok(Object.values(optionalDependencies).every((wanted) => wanted === version));
});

test("returns the findings", async (context) => {
  const url = await serve(context, recording("ignores-tools"));
  const report = await check({ url, binaryPath });
  assert.equal(report.schema, 1);
  assert.deepEqual(report.findings.map(({ id }) => id), ["tools-not-rendered", "tool-results-not-rendered"]);
  assert.equal(report.error, null);
});

test("a server that cannot be reached is a result", async () => {
  const report = await check({ url: "http://127.0.0.1:9", binaryPath });
  assert.equal(report.error?.code, "unreachable");
});

test("passes every option on", async (context) => {
  const seen = [];
  const url = await serve(context, recording("first-tool-only", seen));
  const tool = { type: "function", function: { name: "write_file", description: "ščř \"$HOME\"", parameters: {} } };
  const report = await check({
    url,
    binaryPath,
    engine: "llama-server",
    model: "--deep",
    minContext: 100_000,
    tools: [tool],
    apiKey: "secret",
    timeoutMs: 4000,
  });
  const posted = seen.filter(({ body }) => body);
  assert.ok(posted.length > 0 && posted.every(({ body }) => body.model === "--deep"));
  assert.ok(seen.every(({ headers }) => headers.authorization === "Bearer secret"));
  assert.ok(seen.some(({ body }) => isDeepStrictEqual(body?.tools, [tool])));
  assert.ok(report.findings.some(({ id }) => id === "context-too-small"));
  assert.ok(report.skipped.some(({ id, reason }) => id === "prompt-reread" && reason === "needs --deep"));
});

test("does not send a key from the environment", async (context) => {
  const seen = [];
  const url = await serve(context, recording("ignores-tools", seen));
  process.env.LMCHECK_API_KEY = "from-the-environment";
  context.after(() => delete process.env.LMCHECK_API_KEY);
  await check({ url, binaryPath });
  assert.ok(seen.length > 0 && seen.every(({ headers }) => headers.authorization === undefined));
});

test("rejects unusable options", async () => {
  await assert.rejects(check({ url: "ftp://127.0.0.1", binaryPath }), isError("bad-options"));
  await assert.rejects(check({ url: "http://127.0.0.1:9", tools: [{}], binaryPath }), isError("bad-options"));
  await assert.rejects(check({ url: "http://127.0.0.1:9\0", binaryPath }), isError("bad-options"));
  await assert.rejects(check({ url: "http://127.0.0.1:9", minContext: 0.5, binaryPath }), (error) => {
    return isError("bad-options")(error) && !error.message.includes("--help");
  });
});

test("stops when the caller aborts", async (context) => {
  const closed = Promise.withResolvers();
  const controller = new AbortController();
  const url = await serve(context, (request) => {
    request.socket.on("close", closed.resolve);
    controller.abort(new Error("no longer needed"));
  });
  await assert.rejects(check({ url, binaryPath, signal: controller.signal }), /no longer needed/);
  // The connection closes only when the program has ended.
  await closed.promise;
  await assert.rejects(check({ url, binaryPath, signal: controller.signal }), /no longer needed/);
});

test("enforces the total time limit", async (context) => {
  const url = await serve(context, () => {});
  const started = performance.now();
  await assert.rejects(check({ url, binaryPath, totalTimeoutMs: 300 }), isError("timeout"));
  assert.ok(performance.now() - started < 3000);
});

test("accepts a time limit of any length", async () => {
  const report = await check({ url: "http://127.0.0.1:9", binaryPath, totalTimeoutMs: Number.MAX_SAFE_INTEGER });
  assert.equal(report.error?.code, "unreachable");
});

test("reports a program that does not work", async () => {
  await assert.rejects(check({ url: "http://127.0.0.1:9", binaryPath: "/does/not/exist" }), isError("failed"));
  await assert.rejects(check({ url: "http://127.0.0.1:9", binaryPath: process.execPath }), isError("failed"));
});
