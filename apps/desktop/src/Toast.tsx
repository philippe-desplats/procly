import { createContext, useCallback, useContext, useEffect, useState, type ReactNode } from "react";

import { FactIcon } from "./FactIcon";

/** How long a toast stays, as the mockup has it. */
const SHOWN = 1900;

const ToastContext = createContext<(message: string) => void>(() => undefined);

/** Says in a toast over the window what the developer just did, one message at a time, the latest one. */
export function ToastProvider({ children }: { children: ReactNode }) {
  // A new object for each message, so that the same words said again get their whole time.
  const [toast, setToast] = useState<{ message: string } | null>(null);
  const show = useCallback((message: string) => {
    setToast({ message });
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
          <p className="toast">
            <FactIcon icon="check" />
            {toast.message}
          </p>
        )}
      </div>
    </ToastContext.Provider>
  );
}

/** Says `message` in the toast. */
export function useToast(): (message: string) => void {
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
