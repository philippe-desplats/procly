import { GlyphMark } from "./Glyph";
import { formatMoment } from "./time";

/**
 * The bar across the bottom of the window: the Daemon on the left, under the sidebar, then when the last Status was
 * read, and at the end the slot of the primary action. The quiet glyph says the Daemon answers: a Daemon that does not
 * takes the whole window, without this bar. `updatedAt` is `null` while no Status was read, and `version` while doctor
 * named none.
 */
export function ActionBar({
  version,
  updatedAt,
  primarySlot,
}: {
  version: string | null;
  updatedAt: number | null;
  /** Told the element the primary action is drawn in, which `PrimaryActionSlot` hands to what owns the action. */
  primarySlot: (element: HTMLElement | null) => void;
}) {
  return (
    <footer className="action-bar" aria-label="Action bar">
      <div className="action-bar-daemon">
        {updatedAt === null ? null : (
          <>
            <GlyphMark glyph="healthy" />
            <span>{version === null ? "Daemon" : `Daemon ${version}`}</span>
          </>
        )}
      </div>
      <div className="action-bar-main">
        {updatedAt === null ? null : <span>{`Status read at ${formatMoment(updatedAt, updatedAt)}`}</span>}
        <div className="action-bar-primary" ref={primarySlot} />
      </div>
    </footer>
  );
}
