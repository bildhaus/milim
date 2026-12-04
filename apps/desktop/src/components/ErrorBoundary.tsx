import { Component, type ErrorInfo, type ReactNode } from "react";
import { recordFrontendError } from "../api";
import { shouldResetErrorBoundary } from "../lib/errorRecovery";

export function errorMessage(error: unknown): string {
  const message = error instanceof Error ? error.message : typeof error === "string" ? error : "";
  return message.trim().slice(0, 600) || "Unknown render error.";
}

type ErrorBoundaryProps = {
  /** Names the surface in diagnostics, such as "message row". */
  label: string;
  /** A caught error is cleared when this value changes, so new content gets a fresh render. */
  resetKey?: unknown;
  fallback: (error: Error, retry: () => void) => ReactNode;
  children: ReactNode;
};

/**
 * Contains a render error to one surface. Without it a throw in a single
 * message row or panel unmounts the whole app, and the only way back is a
 * restart that cancels runs in every other thread.
 */
export class ErrorBoundary extends Component<ErrorBoundaryProps, { error: Error | null }> {
  state: { error: Error | null } = { error: null };
  private reported = new Set<string>();

  static getDerivedStateFromError(error: unknown) {
    return { error: error instanceof Error ? error : new Error(errorMessage(error)) };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    // A row that throws on every streamed update would otherwise flood the log.
    const message = errorMessage(error);
    if (this.reported.has(message)) return;
    this.reported.add(message);
    console.error(`milim ${this.props.label} render error`, error, info);
    void recordFrontendError(
      `${this.props.label}: ${message}`,
      [error.stack, info.componentStack].filter(Boolean).join("\n"),
    ).catch(() => {});
  }

  componentDidUpdate(previous: ErrorBoundaryProps) {
    if (shouldResetErrorBoundary(Boolean(this.state.error), previous.resetKey, this.props.resetKey)) {
      this.setState({ error: null });
    }
  }

  retry = () => this.setState({ error: null });

  render() {
    if (!this.state.error) return this.props.children;
    return this.props.fallback(this.state.error, this.retry);
  }
}

/** Compact stand-in for a transcript row that threw while rendering. */
export function MessageErrorFallback({
  error,
  rawText,
  onRetry,
}: {
  error: unknown;
  rawText: string;
  onRetry?: () => void;
}) {
  return (
    <div className="render-error message-render-error" role="group" aria-label="Message display error" data-testid="message-render-error">
      <div className="render-error-head">
        <span>This message could not be displayed.</span>
        {onRetry && <button type="button" onClick={onRetry}>Try again</button>}
      </div>
      <code className="render-error-detail" dir="ltr">{errorMessage(error)}</code>
      {rawText.trim() ? (
        <details className="render-error-raw">
          <summary>Show raw text</summary>
          <pre dir="auto">{rawText}</pre>
        </details>
      ) : null}
    </div>
  );
}

/** Stand-in for an inspector or manager panel that threw while rendering. */
export function PanelErrorFallback({
  title,
  error,
  onRetry,
  onClose,
}: {
  title: string;
  error: unknown;
  onRetry?: () => void;
  onClose?: () => void;
}) {
  return (
    <div className="render-error panel-render-error" role="alert" data-testid="panel-render-error">
      <div className="render-error-head">
        <span>{title} could not be displayed.</span>
        {onRetry && <button type="button" onClick={onRetry}>Try again</button>}
        {onClose && <button type="button" onClick={onClose}>Close</button>}
      </div>
      <p>The rest of milim keeps working, and running chats are not affected.</p>
      <code className="render-error-detail" dir="ltr">{errorMessage(error)}</code>
    </div>
  );
}

/** Wraps a panel so its render errors stay inside it. */
export function PanelErrorBoundary({
  title,
  resetKey,
  onClose,
  overlay = false,
  children,
}: {
  title: string;
  resetKey?: unknown;
  onClose?: () => void;
  /** Managers are full-window sheets; their fallback needs its own backdrop. */
  overlay?: boolean;
  children: ReactNode;
}) {
  return (
    <ErrorBoundary
      label={`${title} panel`}
      resetKey={resetKey}
      fallback={(error, retry) => {
        const panel = <PanelErrorFallback title={title} error={error} onRetry={retry} onClose={onClose} />;
        return overlay ? <div className="sheet-overlay render-error-overlay" data-native-preview-blocker="true">{panel}</div> : panel;
      }}
    >
      {children}
    </ErrorBoundary>
  );
}
