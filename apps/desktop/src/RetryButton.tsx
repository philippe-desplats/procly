import { useState, type Ref } from "react";

import { FactIcon } from "./FactIcon";
import { GlyphMark } from "./Glyph";

/** Try Again: whether the window still waits for the answer it asked for, and what asks for it. */
export interface Retry {
  waiting: boolean;
  ask: () => void;
}

/**
 * Asks with `refresh` for a tick of the poller, and waits until an answer newer than the one of `answeredAt` comes, or
 * until the tick could not be asked. Asking again meanwhile does nothing.
 */
export function useRetry(answeredAt: number | null, refresh: () => Promise<void>): Retry {
  const [askedAt, setAskedAt] = useState<number | null>(null);
  const waiting = askedAt !== null && askedAt === answeredAt;
  const ask = (): void => {
    if (waiting) {
      return;
    }
    setAskedAt(answeredAt);
    refresh().catch(() => {
      setAskedAt(null);
    });
  };
  return { waiting, ask };
}

/** The Try Again button, which says that it waits: a frozen Daemon takes seconds to be given up on. */
export function RetryButton({ retry, ref }: { retry: Retry; ref?: Ref<HTMLButtonElement> }) {
  return (
    <button
      ref={ref}
      type="button"
      className="button"
      disabled={retry.waiting}
      aria-busy={retry.waiting || undefined}
      onClick={retry.ask}
    >
      {retry.waiting ? (
        <>
          <GlyphMark glyph="busy" />
          Waiting for an answer…
        </>
      ) : (
        <>
          <FactIcon icon="refresh" />
          Try Again
        </>
      )}
    </button>
  );
}
