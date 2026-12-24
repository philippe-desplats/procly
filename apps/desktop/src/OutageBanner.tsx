import { FactIcon } from "./FactIcon";
import { GlyphMark } from "./Glyph";
import { formatMoment } from "./time";
import type { Outage } from "./useOutage";

/**
 * The banner over the last state of a Daemon that stopped answering. It blocks nothing. Only its first words are an
 * alert, so that the count of seconds is not read out again each second.
 */
export function OutageBanner({ outage, onRetry }: { outage: Outage; onRetry: () => void }) {
  return (
    <div className="outage-banner" data-tauri-drag-region>
      <span className="tone-fail">
        <GlyphMark glyph="failure" />
      </span>
      {/* Tauri drags the window only by an element that says so itself, not by its ancestors. */}
      <p data-tauri-drag-region>
        <b role="alert" data-tauri-drag-region>
          The Daemon did not answer
        </b>
        {` for ${outage.seconds} s: ${outage.message}. Last Status at ${formatMoment(outage.lastStatusAt, outage.lastStatusAt)}.`}
      </p>
      <button type="button" className="button" onClick={onRetry}>
        <FactIcon icon="refresh" />
        Try Again
      </button>
    </div>
  );
}
