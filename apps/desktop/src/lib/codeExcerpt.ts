import type { CodeSearchHit } from "../api";

// A source excerpt may itself contain Markdown code fences.
export function formatCodeExcerpt({ path, line, text }: CodeSearchHit): string {
  const fence = "`".repeat(Math.max(3, ...(text.match(/`+/g) ?? []).map((run) => run.length + 1)));
  return `Project reference from ${path}:${line}\n${fence}\n${text}\n${fence}`;
}
