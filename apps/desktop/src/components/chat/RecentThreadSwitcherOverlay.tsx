import type { RecentThreadSwitcherItem } from "../../lib/recentThreads";

export type RecentThreadSwitcherState = {
  items: RecentThreadSwitcherItem[];
  activeIndex: number;
};

export function RecentThreadSwitcherOverlay({
  state,
  onSelect,
}: {
  state: RecentThreadSwitcherState;
  onSelect: (id: string) => void;
}) {
  return (
    <div className="recent-thread-switcher" data-native-preview-blocker="true" aria-live="polite">
      <div
        className="recent-thread-switcher-popover"
        role="listbox"
        aria-label="Recently viewed threads"
      >
        <div className="recent-thread-switcher-title">Recently viewed</div>
        <div className="recent-thread-switcher-list">
          {state.items.map((item, index) => {
            const active = index === state.activeIndex;
            return (
              <button
                key={item.id}
                type="button"
                role="option"
                aria-selected={active}
                className={"recent-thread-switcher-row" + (active ? " active" : "")}
                onMouseDown={(event) => event.preventDefault()}
                onClick={() => onSelect(item.id)}
              >
                <span className="recent-thread-switcher-row-title">
                  {item.title}
                </span>
                {item.metadata && (
                  <span className="recent-thread-switcher-row-meta">
                    {item.metadata}
                  </span>
                )}
              </button>
            );
          })}
        </div>
      </div>
    </div>
  );
}
