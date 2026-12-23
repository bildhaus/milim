import { PANES } from "../../lib/paneSizes";

export const PREVIEW_PANEL_MIN_WIDTH = PANES.inspector.min;

const DEFAULT_PREVIEW_PANEL_WIDTH = PANES.inspector.default ?? PREVIEW_PANEL_MIN_WIDTH;

const CHAT_MAIN_MIN_WIDTH = 420;

const PREVIEW_RESIZE_HANDLE_WIDTH = 8;

// The Context card is resizable; stacking and coexistence use its minimum, and
// a wider saved width is clamped to the space left beside the transcript.
const CONTEXT_PANEL_MIN_WIDTH = PANES.context.min;

export const INSPECTOR_STACK_THRESHOLD =
  PREVIEW_PANEL_MIN_WIDTH + CHAT_MAIN_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH;

export const CONTEXT_STACK_THRESHOLD = CONTEXT_PANEL_MIN_WIDTH + CHAT_MAIN_MIN_WIDTH;

export const CONCURRENT_PANEL_THRESHOLD = INSPECTOR_STACK_THRESHOLD + CONTEXT_PANEL_MIN_WIDTH;

export const PREVIEW_PANEL_STAGE_OVERSHOOT = 32;

export const PREVIEW_PANEL_ANIMATION_MS = 180;

export const COLLAPSED_SIDEBAR_WIDTH = 48;

export function maxPreviewPanelWidth(
  chatBodyWidth?: number,
  reservedWidth = 0,
  overlay = false,
): number {
  const availableWidth =
    chatBodyWidth ??
    (typeof window === "undefined" ? undefined : window.innerWidth);
  if (availableWidth === undefined) return DEFAULT_PREVIEW_PANEL_WIDTH;
  return Math.max(
    PREVIEW_PANEL_MIN_WIDTH,
    availableWidth -
      (overlay ? PREVIEW_RESIZE_HANDLE_WIDTH : reservedWidth + CHAT_MAIN_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH),
  );
}

export function maxContextPanelWidth(chatBodyWidth: number, inspectorDocked: boolean): number {
  return (
    chatBodyWidth -
    CHAT_MAIN_MIN_WIDTH -
    (inspectorDocked ? PREVIEW_PANEL_MIN_WIDTH + PREVIEW_RESIZE_HANDLE_WIDTH : 0)
  );
}

export function clampPreviewPanelWidth(
  width: number,
  chatBodyWidth?: number,
  reservedWidth = 0,
  overlay = false,
): number {
  return Math.round(
    Math.min(
      Math.max(width, PREVIEW_PANEL_MIN_WIDTH),
      maxPreviewPanelWidth(chatBodyWidth, reservedWidth, overlay),
    ),
  );
}

export function prefersReducedMotion(): boolean {
  return (
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-reduced-motion: reduce)").matches
  );
}
