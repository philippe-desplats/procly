import { createContext, useCallback, useContext, useLayoutEffect, useRef } from "react";

import { useToast } from "./Toast";

/** What a toast says when the developer asks for a command while the Daemon does not answer. */
const NOTHING_SENT = "The Daemon did not answer, nothing was sent";

/** Says whether a command may be sent now, and, when it may not, says so in a toast. */
export type MaySend = () => boolean;

/** The gate every command of the window passes, open where no window stands around. */
export const MaySendContext = createContext<MaySend>(() => true);

export function useMaySend(): MaySend {
  return useContext(MaySendContext);
}

/**
 * The gate of the window, shut while `held`, that is while the Daemon does not answer. The function stays the same from
 * one render to the next and reads the newest answer, so a context menu shown before an outage sends nothing during it.
 */
export function useDaemonGate(held: boolean): MaySend {
  const say = useToast();
  const shut = useRef(held);
  useLayoutEffect(() => {
    shut.current = held;
  }, [held]);
  return useCallback(() => {
    if (!shut.current) {
      return true;
    }
    say(NOTHING_SENT, "warning");
    return false;
  }, [say]);
}
