export type LmcheckErrorCode =
  /** There is no program for this operating system and processor, or it was not installed. */
  | "not-installed"
  /** An option is not usable. The message says which one. */
  | "bad-options"
  /** The call took longer than `totalTimeoutMs`. */
  | "timeout"
  /** The program could not be started, or ended without a report. */
  | "failed";

export class LmcheckError extends Error {
  override readonly name = "LmcheckError";

  constructor(
    readonly code: LmcheckErrorCode,
    message: string,
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}
