// Tests of the wrapper with the real program. Needs `cargo build` and `npm run build` to have run.
import assert from "node:assert/strict";
import { once } from "node:events";
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { LmcheckError, check } from "../dist/index.js";

const extension = process.platform === "win32" ? ".exe" : "";
const binaryPath = fileURLToPath(new URL(`../../../target/debug/lmcheck${extension}`, import.meta.url));
assert.ok(existsSync(binaryPath), "run cargo build first");

/** Starts a server for one test and returns its address. */
async function serve(context, handler) {
  const server = createServer(handler);
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  context.after(() => {
    server.closeAllConnections();
    server.close();
  });
  return `http://127.0.0.1:${server.address().port}`;
}

/** Answers like the server that was recorded under this name. */
function recording(name, seen = []) {
  const file = new URL(`../../../tests/recorded/${name}.json`, import.meta.url);
  const exchanges = JSON.parse(readFileSync(file, "utf8"));
  return async (request, response) => {
    const chunks = await request.toArray();
    const body = chunks.length ? JSON.parse(Buffer.concat(chunks).toString()) : null;
    seen.push({ path: request.url, headers: request.headers, body });
    // The recorded runs did not name a model.
    const { model: _, ...unnamed } = body ?? {};
    const exchange = exchanges.find(
      ({ request: known }) => known.path === request.url && isDeepStrictEqual(known.body ?? {}, unnamed),
    );
    const { status, body: reply } = exchange?.reply ?? { status: 404, body: {} };
    response.writeHead(status, { Server: "llama.cpp" }).end(JSON.stringify(reply));
  };
}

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
  assert.equal(report.model, "--deep");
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

test("reports a program that does not work", async () => {
  await assert.rejects(check({ url: "http://127.0.0.1:9", binaryPath: "/does/not/exist" }), isError("failed"));
  await assert.rejects(check({ url: "http://127.0.0.1:9", binaryPath: process.execPath }), isError("failed"));
});
