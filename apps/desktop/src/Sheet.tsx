import { useEffect, useRef, useState, type ReactNode } from "react";

/** What Tab stops on in a sheet. */
const STOPS =
  'button:not(:disabled), input:not(:disabled), select:not(:disabled), a[href], [tabindex]:not([tabindex="-1"])';

/**
 * Gives the focus back to what had it, once the sheet of the component that calls this has closed. The component is the
 * one that stays from the confirmation to the result.
 */
export function useReturnFocus(): void {
  const [previous] = useState(() => document.activeElement);
  useEffect(
    () => () => {
      // A sheet still on screen means that nothing closed: React unmounts and mounts again in development.
      const closed = document.querySelector('[role="dialog"]') === null;
      if (closed && previous instanceof HTMLElement && previous.isConnected) {
        previous.focus();
      }
    },
    [previous],
  );
}

/**
 * A sheet over the window, which keeps the focus until it closes: Tab goes round its controls, and it takes the focus
 * itself where nothing in it has it, so that Escape reaches it. `busy` is while what it confirmed is under way, when
 * neither Escape nor a press around it does anything.
 */
export function Sheet({
  overlay = "overlay",
  className,
  labelledBy,
  busy = false,
  onEscape,
  children,
}: {
  /** The classes of what covers the window behind the sheet. */
  overlay?: string;
  className: string;
  labelledBy: string;
  busy?: boolean;
  onEscape: () => void;
  children: ReactNode;
}) {
  const sheet = useRef<HTMLDivElement>(null);
  // A button that turns disabled, or one that goes with the content of the sheet, drops the focus on the page.
  useEffect(() => {
    if (busy || document.activeElement === document.body) {
      sheet.current?.focus();
    }
  });

  function round(back: boolean): void {
    const stops = [...(sheet.current?.querySelectorAll<HTMLElement>(STOPS) ?? [])];
    const at = stops.indexOf(document.activeElement as HTMLElement);
    const from = at === -1 && back ? 0 : at;
    stops[(from + (back ? -1 : 1) + stops.length) % stops.length]?.focus();
  }

  return (
    <div
      className={overlay}
      // A press around the sheet leaves it the focus.
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) {
          event.preventDefault();
        }
      }}
    >
      <div
        ref={sheet}
        className={className}
        role="dialog"
        aria-modal="true"
        aria-labelledby={labelledBy}
        tabIndex={-1}
        onKeyDown={(event) => {
          if (event.key === "Escape" && !busy) {
            onEscape();
          } else if (event.key === "Tab") {
            event.preventDefault();
            round(event.shiftKey);
          }
        }}
      >
        {children}
      </div>
    </div>
  );
}
