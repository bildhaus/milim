import {
  accountRuntimeKind,
  DEFAULT_ACCOUNT_PROFILE_ID,
  isAccountRuntimeEnabled,
  type AccountProfileList,
  type AccountRuntimeEnablement,
  type ChatMessage,
  type ModelInfo,
  type PrivacyMode,
  type ProviderInfo,
} from "../api.js";
import { peakUsagePercent } from "../components/AccountProfiles.js";
import { accountProfileRuntimeForModel } from "./accountProfiles.js";
import { modelContextBudget } from "./contextCompaction.js";
import { modelDevProfile, modelImageInputSupport, providerForModel } from "./modelPicker.js";
import { isChatCapableModel } from "./onboardingModel.js";
import { isLoopbackProviderEndpoint } from "./providerEndpoint.js";
import { routingEvidence, routingTask, type RoutingOutcome } from "./routingHistory.js";

export interface AutoRouteInput {
  current: string;
  models: ModelInfo[];
  favorites: string[];
  providers: ProviderInfo[];
  privacy: PrivacyMode;
  enabled: AccountRuntimeEnablement;
  accounts?: Record<string, string>;
  draft: string;
  hasImage: boolean;
  needsTools: boolean;
  tokens: number;
  messages: ChatMessage[];
  history?: RoutingOutcome[];
}

// Treat an unknown endpoint conservatively. A CLI can itself be connected
// to a local server, so keep OpenCode and Pi on their current connection.
function localModel(model: ModelInfo, providers: ProviderInfo[]): boolean {
  const provider = providerForModel(model, providers);
  return Boolean(provider && isLoopbackProviderEndpoint(provider.base_url));
}

/** Recent timings from this chat only. Native metrics omit the runtime prefix. */
function typicalSeconds(messages: ChatMessage[], model: string): number | null {
  const durations: number[] = [];
  let route = "";
  for (const message of messages) {
    if (message.modelChange) route = message.modelChange.model;
    const metrics = message.metrics;
    if (message.role !== "assistant" || !metrics?.durationMs || message.streamTerminalOutcome === "interrupted") continue;
    if (metrics.model === model || (route === model && model.slice(model.indexOf(":") + 1) === metrics.model)) {
      durations.push(metrics.durationMs);
    }
  }
  if (!durations.length) return null;
  const recent = durations.slice(-5).sort((a, b) => a - b);
  return recent[Math.floor(recent.length / 2)] / 1000;
}

export function chooseAutoRoute(input: AutoRouteInput, lists: AccountProfileList[], now = Date.now()) {
  const { current, models, providers, favorites, privacy, draft } = input;
  const origin = models.find((item) => item.id === current);
  if (!origin) return null;
  const runtime = accountRuntimeKind(current);
  const localOnly = !runtime && (localModel(origin, providers) || !providerForModel(origin, providers));
  const scoped = runtime === "opencode" || runtime === "pi";
  const complex = draft.length > 800 || /\b(debug|refactor|architect\w*|migrat\w*|investigate|audit|multi[- ]file|race condition|root cause)\b/i.test(draft);
  const task = routingTask(draft);
  let baseline: { id: string; score: number; evidence?: string } | null = null;
  let best: { target: ModelInfo; score: number; reason: string } | null = null;
  for (const id of new Set([current, ...favorites])) {
    const target = models.find((item) => item.id === id);
    if (!target || !isChatCapableModel(target) || !isAccountRuntimeEnabled(id, input.enabled)) continue;
    const profile = modelDevProfile(target, id, { providers });
    if (profile.setupTone !== "ready") continue;
    if (input.needsTools && target.capabilities?.toolUse === false) continue;
    if (input.hasImage && modelImageInputSupport(target) !== "supported") continue;
    if (input.tokens > (modelContextBudget(id, models)?.promptBudget ?? Infinity)) continue;
    const candidateRuntime = accountRuntimeKind(id);
    if (id !== current) {
      if (localOnly && (candidateRuntime || !localModel(target, providers))) continue;
      if (scoped && id.split("/", 1)[0] !== current.split("/", 1)[0]) continue;
      // A CLI's own file reads do not pass through milim's outbound privacy gate.
      if (privacy !== "off" && candidateRuntime && candidateRuntime !== runtime) continue;
    }
    const kind = accountProfileRuntimeForModel(id);
    const list = lists.find((list) => list.runtime === kind);
    const selected = kind && input.accounts?.[kind];
    const account = list?.profiles.find((item) =>
      item.id === (selected === "auto" ? list.auto_selection : selected || DEFAULT_ACCOUNT_PROFILE_ID));
    if (list && !account) continue;
    if (account?.cooled_until_ms && account.cooled_until_ms > now) continue;
    const used = account ? peakUsagePercent(account) : null;
    if (used != null && used >= 100 && !account?.cooled_until_ms) continue;

    const fit = profile.capabilities.includes(complex ? "reasoning" : "fast");
    const seconds = typicalSeconds(input.messages, id);
    // Prioritize task fit, except near a quota cap. Timings break close calls.
    const base = (fit ? 3 : 0) - (used != null && used >= 90 ? 4 : (used ?? 0) / 100)
      + (seconds == null ? 0 : 1 / (1 + seconds));
    const evidence = routingEvidence(input.history ?? [], id, task);
    if (!baseline || base > baseline.score) baseline = { id, score: base, evidence: evidence?.label };
    const score = base + (evidence?.weight ?? 0);
    if (best && best.score >= score) continue;
    const reason = [
      profile.routeLabel,
      complex ? "Complex task" : "Short task",
      fit && (complex ? "Reasoning model" : "Fast model"),
      input.hasImage && "Vision",
      localOnly ? "Local only" : scoped ? "Same connection" : `Privacy ${privacy}`,
      used == null ? "Quota unknown" : `${Math.round(100 - used)}% quota left`,
      seconds != null && `${seconds.toFixed(1)}s typical reply in this chat`,
      evidence?.label,
    ].filter(Boolean).join(" · ");
    best = { target, reason, score };
  }
  if (best && baseline?.evidence && best.target.id !== baseline.id) {
    best.reason += ` · ${baseline.id} ${baseline.evidence}`;
  }
  return best;
}
