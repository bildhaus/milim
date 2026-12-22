import { type ToolInfo } from "../api.js";

export function looksLikeMemoryWriteRequest(input: string): boolean {
  const text = input.toLowerCase();
  if (!text.trim()) return false;
  if (/\b(?:do not|don't|dont|never)\s+(?:remember|memorize|save|store)\b/.test(text)) return false;
  return /\b(?:remember|memorize)\b/.test(text) ||
    /\b(?:save|store|keep)\b.{0,80}\b(?:memory|for later|as context|preference|decision)\b/.test(text) ||
    /\b(?:add|put)\b.{0,80}\b(?:to|in)\s+(?:memory|memories)\b/.test(text);
}

export function looksLikeMcpToolRequest(input: string, tools: readonly ToolInfo[] = []): boolean {
  const text = input.toLowerCase();
  if (!text.trim()) return false;
  if (/(?:^|[^a-z0-9])mcp(?:$|[^a-z0-9])/.test(text)) return true;
  return tools.some((tool) => tool.name.includes("__") && text.includes(`/${tool.name.toLowerCase()}`));
}

export function looksLikeScheduleRequest(input: string): boolean {
  const text = input.toLowerCase();
  if (!text.trim()) return false;
  const automationWords = /\b(automation|automations|schedule|scheduled|cron|recurring|repeat|periodic|hourly|daily|weekly)\b/;
  const recurringInterval = /\bevery\s+(\d+\s+)?(second|seconds|minute|minutes|hour|hours|day|days|weekday|weekdays|week|weeks|month|months)\b/;
  const actionWords = /\b(create|add|set up|setup|start|run|automate|schedule|list|show|open|update|change|pause|resume|disable|enable|delete|remove)\b/;
  return (automationWords.test(text) || recurringInterval.test(text)) && actionWords.test(text);
}
