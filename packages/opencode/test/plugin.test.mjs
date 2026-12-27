// Tests of the plugin with a stand-in for OpenCode. Needs `cargo build` and `npm run build` to have run.
import assert from "node:assert/strict";
import { hostname } from "node:os";
import { test } from "node:test";
import { createSignal } from "solid-js";
import { binaryPath, recording, serve } from "../../npm/test/support.mjs";
import { isLocal } from "../dist/address.js";
import plugin from "../dist/tui.js";

const DOWN = "http://127.0.0.1:9";

/** The parts of OpenCode that the plugin uses. */
function host({ models, storage = {}, server = { hostname: hostname() } }) {
  const [selected, select] = createSignal();
  const toasts = [];
  const handlers = {};
  const context = {
    options: { binaryPath },
    location: undefined,
    client: { server: { info: async () => server } },
    storage: { store: () => [storage, async (change) => change(storage)] },
    ui: {
      model: { current: selected },
      toast: { show: (toast) => toasts.push(toast) },
    },
    data: {
      location: { model: { list: () => models } },
      on(type, handler) {
        handlers[type] = handler;
        return () => delete handlers[type];
      },
    },
  };
  return {
    context,
    toasts,
    handlers,
    storage,
    select: (id) => select({ providerID: "local", modelID: id }),
    reply: () => handlers["session.execution.succeeded"]({ data: {} }),
  };
}

const model = (url, id = "tiny") => ({
  id,
  modelID: id,
  providerID: "local",
  name: id.toUpperCase(),
  settings: { baseURL: `${url}/v1` },
  limit: { context: 200_000, output: 32_000 },
});

/** Starts the plugin and ends it after the test. */
async function start(context, app) {
  const stop = await plugin.setup(app.context);
  context.after(stop);
  return stop;
}

/** Waits until the plugin has read the last answer of the server and had time to act on it. */
async function settled(seen) {
  let before;
  do {
    before = seen.length;
    await new Promise((resolve) => setTimeout(resolve, 400));
  } while (seen.length !== before);
}

test("shows one warning for a broken server", async (context) => {
  const seen = [];
  const url = await serve(context, recording("ignores-tools", seen));
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.equal(app.toasts.length, 1);
  const [{ variant, title, message }] = app.toasts;
  assert.equal(variant, "warning");
  assert.equal(title, "TINY: The model never sees your tools");
  assert.match(message, /use its own chat template/);

  const requests = seen.length;
  app.reply();
  app.select("other");
  app.select("tiny");
  await settled(seen);
  assert.equal(app.toasts.length, 1);
  assert.equal(seen.length, requests, "the server was checked again");
});

test("does not repeat a warning after a restart of OpenCode", async (context) => {
  const seen = [];
  const url = await serve(context, recording("ignores-tools", seen));
  const first = host({ models: [model(url)] });
  await start(context, first);
  first.select("tiny");
  await settled(seen);
  const second = host({ models: [model(url)], storage: first.storage });
  await start(context, second);
  second.select("tiny");
  await settled(seen);
  assert.deepEqual([first.toasts.length, second.toasts.length], [1, 0]);
});

test("is silent about a healthy server", async (context) => {
  const seen = [];
  const url = await serve(context, recording("healthy", seen));
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.notEqual(seen.length, 0);
  app.reply();
  await settled(seen);
  const requests = seen.length;
  app.reply();
  await settled(seen);
  assert.equal(seen.length, requests, "the server was checked after every reply");
  assert.deepEqual(app.toasts, []);
});

test("is silent when the server is down", async (context) => {
  const app = host({ models: [model(DOWN)] });
  await start(context, app);
  app.select("tiny");
  await settled([]);
  assert.deepEqual(app.toasts, []);
});

test("checks a server that was started later", async (context) => {
  const seen = [];
  const answer = recording("ignores-tools", seen);
  let started = false;
  const url = await serve(context, (request, response) =>
    started ? answer(request, response) : request.socket.destroy(),
  );
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.deepEqual(app.toasts, []);
  started = true;
  app.reply();
  await settled(seen);
  assert.equal(app.toasts.length, 1);
});

test("is silent about an unknown server", async (context) => {
  const seen = [];
  const url = await serve(context, (request, response) => {
    seen.push(request.url);
    response.writeHead(404).end("{}");
  });
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.ok(!seen.includes("/"), "looked for another engine before the first reply");
  app.reply();
  await settled(seen);
  assert.ok(seen.includes("/"));
  const requests = seen.length;
  app.reply();
  await settled(seen);
  assert.equal(seen.length, requests, "the server was checked again");
  assert.deepEqual(app.toasts, []);
});

test("leaves other servers alone", async (context) => {
  const seen = [];
  const url = await serve(context, recording("ignores-tools", seen));
  const elsewhere = host({ models: [model(url)], server: { hostname: `not-${hostname()}` } });
  await start(context, elsewhere);
  elsewhere.select("tiny");
  const withoutAddress = host({ models: [{ ...model(url), settings: {} }] });
  await start(context, withoutAddress);
  withoutAddress.select("tiny");
  await settled(seen);
  assert.deepEqual(seen, []);
});

test("sends the key that OpenCode uses", async (context) => {
  const seen = [];
  const url = await serve(context, recording("healthy", seen));
  const { settings, ...rest } = model(url);
  const app = host({ models: [{ ...rest, settings: { ...settings, apiKey: "secret" } }] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.ok(seen.some(({ headers }) => headers.authorization === "Bearer secret"));
});

test("warns when the server has less context than OpenCode is configured for", async (context) => {
  const seen = [];
  const url = await serve(context, recording("healthy", seen));
  const app = host({ models: [{ ...model(url), limit: { context: 65_536, output: 4096 } }] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.equal(app.toasts.length, 1);
  assert.match(app.toasts[0].message, /the app needs 65536/);
});

test("warns when the server has too little context for OpenCode", async (context) => {
  const seen = [];
  const url = await serve(context, recording("two-slots", seen));
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await settled(seen);
  assert.equal(app.toasts.length, 1);
  assert.match(app.toasts[0].message, /the app needs 8192/);
});

test("checks again after a reply that came during the first check", async (context) => {
  const seen = [];
  const answer = recording("ignores-tools", seen);
  const asked = Promise.withResolvers();
  const url = await serve(context, async (request, response) => {
    if (seen.length > 0) return answer(request, response);
    seen.push({});
    asked.resolve();
    await new Promise((resolve) => setTimeout(resolve, 200));
    request.socket.destroy();
  });
  const app = host({ models: [model(url)] });
  await start(context, app);
  app.select("tiny");
  await asked.promise;
  app.reply();
  await settled(seen);
  assert.equal(app.toasts.length, 1);
});

test("stops when OpenCode ends it", async (context) => {
  const seen = [];
  const closed = Promise.withResolvers();
  const url = await serve(context, (request) => {
    seen.push(request.url);
    request.socket.on("close", closed.resolve);
  });
  const app = host({ models: [model(url)] });
  const stop = await start(context, app);
  app.select("tiny");
  await settled(seen);
  await stop();
  // The connection closes only when the program has ended.
  await closed.promise;
  await settled(seen);
  assert.deepEqual(app.toasts, []);
  assert.deepEqual(app.handlers, {});
});

test("knows local addresses", () => {
  const local = [
    "http://localhost:8080/v1",
    "http://127.0.0.1:8080",
    "http://0.0.0.0:8080",
    "http://[::1]:11434/v1",
    "http://192.168.1.20:8080",
    "https://10.0.0.4",
    "http://172.16.0.1",
    "http://[fd12::1]:8080",
    "http://workstation.local:8080",
  ];
  const other = [
    "https://api.example.com/v1",
    "http://172.32.0.1",
    "http://11.0.0.1",
    "http://localhost.example.com",
    "http://127.0.0.1.example.com",
    "http://10.example.com",
    "http://[2001:db8::1]",
    "file:///tmp",
    "localhost",
    "",
  ];
  assert.deepEqual(local.filter((address) => !isLocal(address)), []);
  assert.deepEqual(other.filter(isLocal), []);
});
