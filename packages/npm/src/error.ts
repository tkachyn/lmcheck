export type CulpErrorCode =
  /** There is no program for this operating system and processor, or it was not installed. */
  | "not-installed"
  /** An option is not usable. The message says which one. */
  | "bad-options"
  /** The call took longer than `totalTimeoutMs`. */
  | "timeout"
  /** The program could not be started, or ended without a report. */
  | "failed";

export class CulpError extends Error {
  override readonly name = "CulpError";

  constructor(
    readonly code: CulpErrorCode,
    message: string,
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}
