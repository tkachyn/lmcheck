// Shared by the tests of the packages: the program under test, and servers that answer from recordings.
import assert from "node:assert/strict";
import { once } from "node:events";
import { existsSync, readFileSync } from "node:fs";
import { createServer } from "node:http";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";

const extension = process.platform === "win32" ? ".exe" : "";
export const binaryPath = fileURLToPath(new URL(`../../../target/debug/lmcheck${extension}`, import.meta.url));
assert.ok(existsSync(binaryPath), "run cargo build first");

/** Starts a server for one test and returns its address. */
export async function serve(context, handler) {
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
export function recording(name, seen = []) {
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
    const isKnown = exchanges.some(({ request: known }) => known.path === request.url);
    const { status, body: reply } = exchange?.reply ?? { status: isKnown ? 400 : 404, body: {} };
    response.writeHead(status, { Server: "llama.cpp" }).end(JSON.stringify(reply));
  };
}
