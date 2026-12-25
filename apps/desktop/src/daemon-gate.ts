import { createContext, useCallback, useContext, useLayoutEffect, useRef } from "react";

import type { DaemonSnapshot } from "./daemon";
import { useToast } from "./Toast";

/**
 * What a toast says when a command is refused, `null` while commands may be sent. `answer` is what the poller last
 * said and `snapshot` what the window draws of it. A command is refused under every screen that takes the window, and
 * while the Daemon gives no answer, when what is on screen is old. A Daemon that answered something other than a
 * Status is not held while its last Status stays on screen.
 */
export function refusalOf(answer: DaemonSnapshot, snapshot: DaemonSnapshot): string | null {
  switch (answer.kind) {
    case "no-daemon":
      return "The Daemon is not running, nothing was sent";
    case "protocol-mismatch":
      return "The Daemon speaks another protocol, nothing was sent";
    case "failure":
      if (answer.unanswered) {
        return "The Daemon did not answer, nothing was sent";
      }
      return snapshot.kind === "failure" ? "The Daemon answered with an error, nothing was sent" : null;
    default:
      return null;
  }
}

/** Says whether a command may be sent now, and, when it may not, says so in a toast. */
export type MaySend = () => boolean;

/** The gate every command of the window passes, open where no window stands around. */
export const MaySendContext = createContext<MaySend>(() => true);

export function useMaySend(): MaySend {
  return useContext(MaySendContext);
}

/**
 * The gate of the window, shut while `refusal` says why. The function stays the same from one render to the next and
 * reads the newest one, so a context menu shown before an outage sends nothing during it.
 */
export function useDaemonGate(refusal: string | null): MaySend {
  const say = useToast();
  const why = useRef(refusal);
  useLayoutEffect(() => {
    why.current = refusal;
  }, [refusal]);
  return useCallback(() => {
    if (why.current === null) {
      return true;
    }
    say(why.current, "warning");
    return false;
  }, [say]);
}
