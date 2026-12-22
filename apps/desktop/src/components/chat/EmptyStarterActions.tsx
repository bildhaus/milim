import type { EmptyStarterStrip, EmptyStarterSuggestionIcon } from "../../lib/emptyStarterSuggestions";
import type { ReactNode } from "react";
import { ArrowRight, Code, GitBranch, Pencil, Refresh } from "../icons";

function emptyStarterIcon(icon: EmptyStarterSuggestionIcon): ReactNode {
  switch (icon) {
    case "arrow":
      return <ArrowRight size={13} />;
    case "git":
      return <GitBranch size={13} />;
    case "pencil":
      return <Pencil size={13} />;
    case "refresh":
      return <Refresh size={13} />;
    default:
      return <Code size={13} />;
  }
}

export function EmptyStarterActions({
  strip,
  onSelect,
}: {
  strip: EmptyStarterStrip;
  onSelect: (id: string, prompt: string) => void;
}) {
  return (
    <section
      className={`empty-starter-strip${strip.context ? " has-context" : ""}${strip.loading ? " loading" : ""}`}
      data-testid="empty-starter-strip"
    >
      {strip.context && (
        <div
          className="empty-starter-context"
          data-testid="empty-starter-context"
          title={strip.context}
        >
          <span className="empty-starter-context-icon" aria-hidden="true">
            <GitBranch size={12} />
          </span>
          <span>{strip.context}</span>
        </div>
      )}
      <div
        className="empty-starter-actions"
        aria-label={strip.loading ? undefined : "Starter prompts"}
        aria-hidden={strip.loading || undefined}
      >
        {strip.loading
          ? [0, 1, 2].map((index) => (
              <span className="empty-starter-placeholder" key={index} />
            ))
          : strip.suggestions.map((suggestion) => (
              <button
                type="button"
                className="empty-starter-action"
                data-testid="empty-starter-action"
                key={suggestion.id}
                title={`${suggestion.label}: ${suggestion.detail}`}
                onClick={() => onSelect(suggestion.id, suggestion.prompt)}
              >
                <span className="empty-starter-icon" aria-hidden="true">
                  {emptyStarterIcon(suggestion.icon)}
                </span>
                <span className="empty-starter-copy">
                  <span className="empty-starter-label">
                    {suggestion.label}
                  </span>
                  <span className="empty-starter-detail">
                    {suggestion.detail}
                  </span>
                </span>
              </button>
            ))}
      </div>
    </section>
  );
}
