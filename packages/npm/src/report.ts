// Generated from schema/report.v1.json by scripts/report-types.mjs.

export type ErrorCode =
  /**
   * Nothing accepted the connection.
   */
  | "unreachable"
  /**
   * The connection broke before the reply was complete.
   */
  | "connection-lost"
  /**
   * A request or the whole run took too long.
   */
  | "timeout"
  /**
   * The server refused the API key, or needs one.
   */
  | "unauthorized"
  /**
   * The reply was not in the expected format, or was too large.
   */
  | "bad-reply"
  /**
   * The server is not an engine this tool knows.
   */
  | "unknown-engine"
  /**
   * The server is a known engine that this tool cannot check.
   */
  | "unsupported-engine"
  /**
   * The server is still starting or loading a model.
   */
  | "not-ready"
  /**
   * The server holds several models and none was chosen.
   */
  | "model-required"
  /**
   * The chosen model does not exist or is not loaded.
   */
  | "model-not-available";
/**
 * A measured value.
 */
export type Evidence = number | string;
/**
 * What has to change.
 */
export type FixKind =
  /**
   * The chat template.
   */
  | "template"
  /**
   * An option of the server.
   */
  | "option"
  /**
   * The choice of model.
   */
  | "model"
  /**
   * The request the calling app sends.
   */
  | "request"
  /**
   * The cause is not known.
   */
  | "unknown";
/**
 * How certain a finding is.
 */
export type Level =
  /**
   * Observed directly in what the running engine produced.
   */
  | "proven"
  /**
   * Inferred from what the engine produced.
   */
  | "likely"
  /**
   * Does not match a reference, which can be deliberate.
   */
  | "different";

/**
 * The result of one run.
 */
export interface Report {
  /**
   * The context of the model, or null if the server does not report it, for example because the model is not
   * loaded.
   */
  context: ContextInfo | null;
  /**
   * How long the run took.
   */
  duration_ms: number;
  /**
   * The engine that answered, or null if none was recognised.
   */
  engine: EngineInfo | null;
  /**
   * Why the run could not be completed, or null.
   */
  error: RunError | null;
  /**
   * Faults, most important first.
   */
  findings: Finding[];
  /**
   * The model that was checked, if known.
   */
  model: string | null;
  /**
   * Ids of checks that found no fault.
   */
  passed: string[];
  /**
   * Version of this format. Fields can be added within a version, but never removed or changed.
   */
  schema: 1;
  /**
   * Checks that did not run.
   */
  skipped: Skipped[];
  /**
   * Version of the tool that wrote the report.
   */
  tool_version: string;
}
/**
 * How long conversations can be, in tokens.
 */
export interface ContextInfo {
  /**
   * What one conversation gets.
   */
  per_conversation: number;
  /**
   * What the model supports, if known.
   */
  supported_by_model: number | null;
}
/**
 * The program that serves the model.
 */
export interface EngineInfo {
  name: string;
  version: string | null;
}
/**
 * Why a run could not be completed.
 */
export interface RunError {
  code: ErrorCode;
  message: string;
}
/**
 * One fault.
 */
export interface Finding {
  /**
   * What was observed and what it means.
   */
  detail: string;
  /**
   * Measured values behind the finding. Never contains prompts, messages or tool contents.
   */
  evidence: {
    [k: string]: Evidence;
  };
  fix: Fix;
  /**
   * Permanent id of the check.
   */
  id: string;
  level: Level;
  /**
   * Ids of checks whose fault is a consequence of this one.
   */
  related: string[];
  /**
   * One line for a notification.
   */
  title: string;
}
/**
 * How to correct a fault. The tool never applies it.
 */
export interface Fix {
  /**
   * Options or a setting to use, with placeholders in angle brackets. Null if there is no single one.
   */
  command: string | null;
  kind: FixKind;
  /**
   * Whether the server has to be started again.
   */
  needs_restart: boolean;
  summary: string;
}
/**
 * A check that did not run.
 */
export interface Skipped {
  id: string;
  reason: string;
}
