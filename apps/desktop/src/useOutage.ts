import { useEffect, useState } from "react";

import type { DaemonSnapshot } from "./daemon";

/** How long a Daemon that stops answering leaves the last state on screen before the blocking screen. */
export const OUTAGE_LIMIT_MS = 30_000;

type StatusSnapshot = Extract<DaemonSnapshot, { kind: "status" }>;

/**
 * An outage still short enough for the last state to stay on screen: why, since how long, and when a Status last
 * answered. `unanswered` when the Daemon gave no answer at all.
 */
export interface Outage {
  message: string;
  unanswered: boolean;
  seconds: number;
  lastStatusAt: number;
}

/**
 * What the window draws from the answer of the poller. A Daemon that answers badly or not at all, after a Status, keeps
 * that Status on screen, with the `outage` that says so, until it has lasted `OUTAGE_LIMIT_MS`. A Daemon that stops
 * running, or speaks another protocol, is not an outage, and nothing of what it said before is kept.
 */
export function useOutage(answer: DaemonSnapshot): { snapshot: DaemonSnapshot; outage: Outage | null } {
  const [last, setLast] = useState<StatusSnapshot | null>(null);
  const kept = answer.kind === "status" ? answer : answer.kind === "failure" ? last : null;
  // Kept while rendering, as React advises for state that follows a prop.
  if (kept !== last) {
    setLast(kept);
  }

  const failing = answer.kind === "failure" && kept !== null;
  const [elapsed, setElapsed] = useState(0);
  if (!failing && elapsed !== 0) {
    setElapsed(0);
  }
  // Counted from the first failure, on a clock of the window: the next tick may be 30 s away.
  useEffect(() => {
    if (!failing) {
      return;
    }
    const since = Date.now();
    const timer = setInterval(() => {
      const next = Date.now() - since;
      setElapsed(next);
      if (next >= OUTAGE_LIMIT_MS) {
        clearInterval(timer);
      }
    }, 1000);
    return () => {
      clearInterval(timer);
    };
  }, [failing]);

  if (answer.kind !== "failure" || kept === null || elapsed >= OUTAGE_LIMIT_MS) {
    return { snapshot: answer, outage: null };
  }
  return {
    snapshot: kept,
    outage: {
      message: answer.message,
      unanswered: answer.unanswered,
      seconds: Math.floor(elapsed / 1000),
      lastStatusAt: kept.at,
    },
  };
}
