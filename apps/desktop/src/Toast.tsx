import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";

import { FactIcon } from "./FactIcon";
import { GlyphMark } from "./Glyph";

/** How long a toast stays, as the mockup has it. */
const SHOWN = 1900;

/** What a toast tells: that what was asked is done, or a warning that it is not. */
type Tone = "done" | "warning";

type Say = (message: string, tone?: Tone) => void;

const ToastContext = createContext<Say>(() => undefined);

/** Says in a toast over the window what became of what the developer asked, one message at a time, the latest one. */
export function ToastProvider({ children }: { children: ReactNode }) {
  // A new object for each message, so that the same words said again get their whole time.
  const [toast, setToast] = useState<{ message: string; tone: Tone } | null>(null);
  const show = useCallback<Say>((message, tone = "done") => {
    setToast({ message, tone });
  }, []);
  useEffect(() => {
    if (toast === null) {
      return undefined;
    }
    const gone = setTimeout(() => {
      setToast(null);
    }, SHOWN);
    return () => {
      clearTimeout(gone);
    };
  }, [toast]);
  return (
    <ToastContext.Provider value={show}>
      {children}
      {/* Always there, so that a screen reader hears the message that enters it. */}
      <div className="toast-region" aria-live="polite">
        {toast === null ? null : (
          <p className={toast.tone === "warning" ? "toast toast-warning" : "toast"}>
            {toast.tone === "warning" ? <GlyphMark glyph="warning" /> : <FactIcon icon="check" />}
            {toast.message}
          </p>
        )}
      </div>
    </ToastContext.Provider>
  );
}

/** Says `message` in the toast, as something done unless `tone` says it is a warning. */
export function useToast(): Say {
  return useContext(ToastContext);
}

/** Copies `text` and says `message` once it is in the clipboard, nothing when the clipboard refuses it. */
export function useCopy(): (text: string, message: string) => void {
  const show = useContext(ToastContext);
  return useCallback(
    (text: string, message: string) => {
      navigator.clipboard.writeText(text).then(
        () => {
          show(message);
        },
        () => undefined,
      );
    },
    [show],
  );
}
