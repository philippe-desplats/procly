import { GlyphMark } from "./Glyph";
import { formatMoment } from "./time";

/**
 * The bar across the bottom of the window: the Daemon on the left, under the sidebar, then when the last Status was
 * read, and at the end the slot of the primary action. A Daemon that cannot be used takes the whole window, without
 * this bar. `updatedAt` is `null` while no Status was read, and `version` while doctor named none. The quiet glyph says
 * the Daemon answers, so it goes while `answering` is false, during an outage short enough for the last state to stay.
 */
export function ActionBar({
  version,
  updatedAt,
  answering,
  held,
  primarySlot,
  panelOpen,
  onActions,
}: {
  version: string | null;
  updatedAt: number | null;
  answering: boolean;
  /** Whether the actions wait for a Daemon that stopped answering, which the bar says in place of the primary one. */
  held: boolean;
  /** Told the element the primary action is drawn in, which `PrimaryActionSlot` hands to what owns the action. */
  primarySlot: (element: HTMLElement | null) => void;
  panelOpen: boolean;
  /** Opens or closes the Actions panel. */
  onActions: () => void;
}) {
  return (
    <footer className="action-bar" aria-label="Action bar">
      <div className="action-bar-daemon">
        {updatedAt === null ? null : (
          <>
            {answering ? <GlyphMark glyph="healthy" /> : null}
            <span>{version === null ? "Daemon" : `Daemon ${version}`}</span>
          </>
        )}
      </div>
      <div className="action-bar-main">
        {updatedAt === null ? null : <span>{`Status read at ${formatMoment(updatedAt, updatedAt)}`}</span>}
        <div className="action-bar-primary" ref={primarySlot}>
          {held ? <span>Actions wait for the Daemon</span> : null}
        </div>
        {/* The panel leaves a press here to the click, which toggles it. */}
        <button
          type="button"
          className="button action-bar-actions"
          data-actions-trigger
          aria-haspopup="dialog"
          aria-expanded={panelOpen}
          aria-keyshortcuts="Meta+K"
          onClick={onActions}
        >
          Actions
          <kbd aria-hidden="true">⌘K</kbd>
        </button>
      </div>
    </footer>
  );
}
