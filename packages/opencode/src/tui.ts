import { hostname } from "node:os";
import type { Plugin } from "@opencode/plugin/tui";
import { type CheckOptions, type ErrorCode, type Report, check } from "lmcheck";
import { createEffect } from "solid-js";
import { isLocal } from "./address.js";

const WARNING_MS = 20_000;
/** What OpenCode assumes for a model without a configured context. */
const ASSUMED_CONTEXT = 200_000;
/** OpenCode 2.6.7 sends about 6000 tokens with the first message, which leaves too little room in a smaller context. */
const SMALLEST_CONTEXT = 8192;
/** Errors that mean that lmcheck does not know the server. */
const OTHER_ENGINES: ErrorCode[] = ["unknown-engine", "unsupported-engine"];

interface Target {
  /** The name that OpenCode shows for the model. */
  name: string;
  options: CheckOptions & { model: string };
}

/** `checked` means that no fault was found, but the model may not have been loaded yet. */
type State = "running" | "checked" | "done";

const plugin: Plugin.Definition = {
  id: "lmcheck",
  setup(context) {
    const states = new Map<string, State>();
    /** Models that replied while their check was running. */
    const repliedMeanwhile = new Set<string>();
    const stopped = new AbortController();
    const binaryPath: unknown = context.options["binaryPath"];
    const program = typeof binaryPath === "string" ? { binaryPath } : {};
    const [warned, remember] = context.storage.store<Record<string, string>>("warned", { initial: {} });

    const start = async (target: Target, afterReply: boolean) => {
      const key = `${target.options.url} ${target.options.model}`;
      const state = states.get(key);
      if (state === "running" && afterReply) repliedMeanwhile.add(key);
      if (state === "running" || state === "done" || (state === "checked" && !afterReply)) return;
      states.set(key, "running");
      let next: State = "checked";
      try {
        if (await isOnThisComputer(context.client)) {
          // Asking Ollama for a prompt can load a model again that another app loaded with its own settings. After a
          // reply, the model runs with the settings of OpenCode.
          const engine = afterReply ? "auto" : "llama-server";
          const report = await check({ ...target.options, ...program, engine, signal: stopped.signal });
          if (!stopped.signal.aborted) next = await handle(target, report, key, afterReply);
        } else {
          next = "done";
        }
      } catch {
        // The plugin must never get in the way, so a check that cannot run stays silent.
      }
      states.set(key, next);
      if (repliedMeanwhile.delete(key) && !stopped.signal.aborted) await start(target, true);
    };

    const handle = async (target: Target, report: Report, key: string, afterReply: boolean): Promise<State> => {
      if (report.error) return afterReply && OTHER_ENGINES.includes(report.error.code) ? "done" : "checked";
      const finding = report.findings.find(({ level }) => level === "proven" || level === "likely");
      if (!finding) return afterReply ? "done" : "checked";

      const server = `${key} ${report.engine?.name} ${report.engine?.version}`;
      if (warned[server] === finding.id) return "done";
      const { summary, command } = finding.fix;
      context.ui.toast.show({
        variant: "warning",
        title: `${target.name}: ${finding.title}`,
        message: [finding.detail, summary, command].filter(Boolean).join("\n\n"),
        duration: WARNING_MS,
      });
      await remember((draft) => {
        draft[server] = finding.id;
      });
      return "done";
    };

    createEffect(() => {
      const target = selectedTarget(context);
      if (target) void start(target, false);
    });
    const afterReply = () => {
      const target = selectedTarget(context);
      if (target) void start(target, true);
    };
    const subscriptions = [
      context.data.on("session.execution.succeeded", afterReply),
      context.data.on("session.execution.failed", afterReply),
    ];
    return () => {
      for (const unsubscribe of subscriptions) unsubscribe();
      stopped.abort();
    };
  },
};

export default plugin;

type Context = Parameters<Plugin.Definition["setup"]>[0];

/** The selected model, if a local server runs it. */
function selectedTarget(context: Context): Target | undefined {
  const selected = context.ui.model.current();
  const model = context.data.location.model
    .list(context.location)
    ?.find(({ id, providerID }) => id === selected?.modelID && providerID === selected.providerID);
  const url: unknown = model?.settings?.["baseURL"];
  if (!model || typeof url !== "string" || !isLocal(url)) return undefined;
  // OpenCode shortens a conversation only when it nears the configured context, so the server has to offer as much.
  const { context: configured } = model.limit;
  const isConfigured = Number.isSafeInteger(configured) && configured > 0 && configured !== ASSUMED_CONTEXT;
  const minContext = isConfigured ? configured : SMALLEST_CONTEXT;
  const options: Target["options"] = { url, model: model.modelID, minContext };
  const apiKey: unknown = model.settings?.["apiKey"];
  if (typeof apiKey === "string") options.apiKey = apiKey;
  return { name: model.name, options };
}

/** The interface can be connected to an OpenCode server elsewhere, where a local address means another computer. */
async function isOnThisComputer(client: Context["client"]): Promise<boolean> {
  const server = await client.server.info();
  return server.hostname === undefined || server.hostname === hostname();
}
