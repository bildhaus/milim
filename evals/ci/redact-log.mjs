#!/usr/bin/env node
// Redact credentials from the desktop app's log before headless-evals.sh
// keeps it as a CI artifact: stdin to stdout.
//
// The log is the app's stdout and stderr. The provider key is passed to the
// app only through its environment and the app does not print it, so this is
// a second line of defense: the key's literal value (MILIM_EVAL_PROVIDER_KEY
// in this process's environment), bearer tokens, and strings shaped like API
// keys are replaced with `[redacted]`.

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const REDACTED = "[redacted]";

/** `text` with every literal `secrets` value and every credential-shaped string replaced. */
export function redact(text, secrets = []) {
  let value = text;
  for (const secret of secrets) {
    if (typeof secret === "string" && secret.length >= 8) value = value.split(secret).join(REDACTED);
  }
  return value
    .replace(/\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}/gi, `$1${REDACTED}`)
    .replace(/\b(sk|pk|rk|ghp|gho|ghs|github_pat|xox[abprs])[-_][A-Za-z0-9_-]{16,}/g, REDACTED)
    .replace(
      /("?(?:api[_-]?key|token|secret|password|authorization)"?\s*[:=]\s*"?)(?!\[redacted\])[^\s"',;&]{8,}/gi,
      `$1${REDACTED}`,
    );
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.stdout.write(redact(readFileSync(0, "utf8"), [process.env.MILIM_EVAL_PROVIDER_KEY]));
}
