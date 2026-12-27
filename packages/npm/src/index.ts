import { runLmcheck } from "./run.js";
import type { Report } from "./report.js";

export type * from "./report.js";
export { LmcheckError, type LmcheckErrorCode } from "./error.js";

export interface CheckOptions {
  /** Address of the server, for example `http://127.0.0.1:8080`. A trailing `/v1` is accepted. */
  url: string;
  /** Engine to expect at the address. Default: `auto`. */
  engine?: "auto" | "llama-server" | "ollama";
  /** Model to check. Ollama needs it, llama-server only if it manages several models. */
  model?: string;
  /** Also run checks that generate text. They use the model, and can push a conversation out of the server's cache. */
  deep?: boolean;
  /** Tokens that every conversation of the app needs. Without it, a context that is too small is not reported. */
  minContext?: number;
  /** The tool definitions that the app sends, in the format of the chat completions API. */
  tools?: readonly unknown[];
  /** Key for the server, sent as a bearer token. */
  apiKey?: string;
  /** Time limit for each request that does not use the model, in milliseconds. Default: 5000. */
  timeoutMs?: number;
  /** Time limit for the whole call, in milliseconds. Default: 35000. */
  totalTimeoutMs?: number;
  /** Ends the check early. */
  signal?: AbortSignal;
  /** Path of the lmcheck program. Default: the one installed with this package. */
  binaryPath?: string;
}

/**
 * Checks the server once.
 *
 * A server that cannot be checked is a result, not an exception: the report then has an `error`. The promise is
 * rejected with an `LmcheckError` if the program could not run, and with the reason of `signal` if that ended the call.
 */
export async function check(options: CheckOptions): Promise<Report> {
  const args = ["--format", "json", `--url=${options.url}`];
  if (options.engine !== undefined) args.push(`--engine=${options.engine}`);
  if (options.model !== undefined) args.push(`--model=${options.model}`);
  if (options.deep) args.push("--deep");
  if (options.minContext !== undefined) args.push(`--min-context=${options.minContext}`);
  if (options.timeoutMs !== undefined) args.push(`--timeout-ms=${options.timeoutMs}`);
  if (options.tools !== undefined) args.push("--tools=-");
  return runLmcheck({
    args,
    input: options.tools === undefined ? "" : JSON.stringify(options.tools),
    apiKey: options.apiKey,
    totalTimeoutMs: options.totalTimeoutMs ?? 35_000,
    signal: options.signal,
    binaryPath: options.binaryPath,
  });
}
