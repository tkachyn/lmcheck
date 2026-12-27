import { type ChildProcessWithoutNullStreams, spawn } from "node:child_process";
import { findBinary } from "./binary.js";
import { LmcheckError } from "./error.js";
import type { Report } from "./report.js";

const BAD_ARGUMENTS = 3;
const MAX_OUTPUT_BYTES = 16 * 1024 * 1024;

interface Run {
  args: string[];
  input: string;
  apiKey: string | undefined;
  totalTimeoutMs: number;
  signal: AbortSignal | undefined;
  binaryPath: string | undefined;
}

export function runLmcheck(run: Run): Promise<Report> {
  return new Promise((resolve, reject) => {
    const { signal } = run;
    signal?.throwIfAborted();

    // Only a key that the caller passed on purpose may reach the server.
    const { LMCHECK_API_KEY: _, ...env } = process.env;
    if (run.apiKey !== undefined) env["LMCHECK_API_KEY"] = run.apiKey;
    const child = start(run.binaryPath ?? findBinary(), run.args, env);

    const end = (settle: () => void) => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", onAbort);
      child.kill("SIGKILL");
      settle();
    };
    const fail = (error: unknown) => end(() => reject(error));
    const onAbort = () => fail(signal?.reason);
    const timer = setTimeout(
      () => fail(new LmcheckError("timeout", `lmcheck did not finish within ${run.totalTimeoutMs} ms`)),
      run.totalTimeoutMs,
    );
    signal?.addEventListener("abort", onAbort, { once: true });

    const output = { stdout: [] as Buffer[], stderr: [] as Buffer[] };
    let size = 0;
    for (const name of ["stdout", "stderr"] as const) {
      child[name].on("data", (chunk: Buffer) => {
        size += chunk.length;
        if (size > MAX_OUTPUT_BYTES) return fail(new LmcheckError("failed", "lmcheck wrote too much output"));
        output[name].push(chunk);
      });
    }
    child.on("error", (cause) => {
      fail(new LmcheckError("failed", `lmcheck could not be started: ${cause.message}`, { cause }));
    });
    child.on("close", (code, killedBy) => {
      const [stdout, stderr] = [output.stdout, output.stderr].map((chunks) => Buffer.concat(chunks).toString("utf8"));
      end(() => {
        const message = stderr?.trim();
        if (code === BAD_ARGUMENTS) {
          return reject(new LmcheckError("bad-options", message?.replace(/^error: /, "") || "bad options"));
        }
        try {
          resolve(JSON.parse(stdout ?? "") as Report);
        } catch (cause) {
          const ending = killedBy ?? `exit code ${code}`;
          const detail = message ? `: ${message}` : "";
          reject(new LmcheckError("failed", `lmcheck ended without a report (${ending})${detail}`, { cause }));
        }
      });
    });
    // The program may end before it has read its input, for example because of a bad option.
    child.stdin.on("error", () => {});
    child.stdin.end(run.input);
  });
}

function start(program: string, args: string[], env: NodeJS.ProcessEnv): ChildProcessWithoutNullStreams {
  try {
    return spawn(program, args, { env, shell: false, stdio: ["pipe", "pipe", "pipe"], windowsHide: true });
  } catch (cause) {
    // Node refuses some arguments itself, for example text with a null character.
    throw new LmcheckError("bad-options", cause instanceof Error ? cause.message : String(cause), { cause });
  }
}
