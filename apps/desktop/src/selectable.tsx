import { createContext, useContext, useEffect, useRef, type ReactNode } from "react";

import { sameSelection, type Selection } from "./selection";

/** The button of a row or a tile that picks its item. */
export const PICKER = "[data-picker]";

/** What a click opens the drawer from: a row or a tile, and a button that shows its output. */
const OPENS = `${PICKER}, [data-opens-output]`;

/** How long after a click, and how far from it, a press on the drawer is still the 2nd of a double click. */
const SLOW_CLICK_MS = 1000;
const SLOP = 5;

/** Where and when the clicks under way started. `on` is what they opened the drawer from, `null` for anything else. */
interface FirstClick {
  on: Element | null;
  x: number;
  y: number;
  at: number;
}

/**
 * The 2nd click of a double click that started on a row, a tile or a button that shows an output reaches it or nothing:
 * the drawer opens over the list and the list scrolls, and neither may let that click act on what came under the
 * pointer, such as the Stop of the drawer. A system may take the 2 clicks for separate ones, so a press on the drawer
 * that comes back to the same place within 1 s reaches nothing either, its resize handle included. `onStray` is told of
 * a double click that ended elsewhere.
 */
export function useRowDoubleClick(onStray: () => void): void {
  const first = useRef<FirstClick | null>(null);
  // Whether the press under way came back to the drawer as a click of its own.
  const stray = useRef(false);
  useEffect(() => {
    const comesBack = (event: MouseEvent): boolean => {
      const click = first.current;
      return (
        click !== null &&
        click.on !== null &&
        (event.target as Element).closest(".drawer") !== null &&
        Date.now() - click.at < SLOW_CLICK_MS &&
        Math.hypot(event.clientX - click.x, event.clientY - click.y) <= SLOP
      );
    };
    // A pointer event carries no count of clicks: the resize handle is kept by the place of the press alone.
    const pressed = (event: PointerEvent): void => {
      if (comesBack(event)) {
        event.stopPropagation();
      }
    };
    const guard = (event: MouseEvent): void => {
      const target = event.target as Element;
      if (event.type === "mousedown") {
        stray.current = comesBack(event);
        if (stray.current && first.current !== null) {
          // The press after this one is its own.
          first.current.at = -Infinity;
        } else if (event.detail <= 1) {
          first.current = { on: target.closest(OPENS), x: event.clientX, y: event.clientY, at: Date.now() };
        }
      }
      const on = first.current?.on ?? null;
      // A click of the keyboard carries no count, and is never held.
      const doubled = event.detail > 1 && on !== null && !on.contains(target);
      if (doubled || (stray.current && event.detail > 0)) {
        event.preventDefault();
        event.stopPropagation();
        if (event.type === "dblclick") {
          onStray();
        }
      }
    };
    // Caught on their way down, before what they would reach.
    const types = ["mousedown", "mouseup", "click", "dblclick"] as const;
    window.addEventListener("pointerdown", pressed, true);
    for (const type of types) {
      window.addEventListener(type, guard, true);
    }
    return () => {
      window.removeEventListener("pointerdown", pressed, true);
      for (const type of types) {
        window.removeEventListener(type, guard, true);
      }
    };
  }, [onStray]);
}

/** What is selected in the center, and how a row selects itself. The window keeps what its rows and tiles pick. */
export interface SelectionControl {
  selection: Selection | null;
  select: (selection: Selection) => void;
  /** Keeps the Output of an item in a tab of its own, which a double click on its row asks for. */
  pin: (selection: Selection) => void;
  /** Told of a row about to be picked, so that the Output drawer does not cover it. */
  keep: (row: Element) => void;
  /** Shows the context menu of a row, which a right-click on it asks for once the row is selected. */
  showMenu: (selection: Selection) => void;
}

export const SelectionContext = createContext<SelectionControl>({
  selection: null,
  select: () => undefined,
  pin: () => undefined,
  keep: () => undefined,
  showMenu: () => undefined,
});

/**
 * A row or a tile of the center that the developer can pick, to have the Output drawer explain it and follow its output.
 */
export function SelectableRow({
  target,
  seen,
  tile = false,
  failed = false,
  wide = false,
  className,
  trail,
  children,
}: {
  target: Selection;
  seen: boolean;
  /** Whether it is drawn as a tile rather than as a row. */
  tile?: boolean;
  /** Whether it is a tile of a failure that is not Seen, which takes a tint. */
  failed?: boolean;
  /** Whether the row has a column for where the item runs, between what it is and its time and ports. */
  wide?: boolean;
  /** A class of the row beside `item`. */
  className?: string | undefined;
  /** What ends the row beside the button that picks it, such as the port pills, which are buttons of their own. */
  trail?: ReactNode;
  children: ReactNode;
}) {
  const { selection, select, pin, keep, showMenu } = useContext(SelectionContext);
  const picked = sameSelection(selection, target);
  const base = tile ? "tile" : "item";
  const picker = tile ? "tile-select" : wide ? "item-select item-select-wide" : "item-select";
  return (
    <li
      className={className === undefined ? base : `${base} ${className}`}
      data-failed={failed ? "true" : undefined}
      data-seen={seen ? "true" : undefined}
      data-selected={picked ? "true" : undefined}
      onContextMenu={(event) => {
        // The native menu of the row replaces the one of the webview, as in a list of the Finder.
        event.preventDefault();
        keep(event.currentTarget.querySelector(PICKER) ?? event.currentTarget);
        select(target);
        showMenu(target);
      }}
    >
      <button
        type="button"
        className={picker}
        // Tells a picker from the other buttons that stay pressed: Enter on the picked one runs its primary action.
        data-picker
        aria-pressed={picked}
        onClick={(event) => {
          keep(event.currentTarget);
          select(target);
        }}
        onDoubleClick={() => {
          pin(target);
        }}
      >
        {children}
      </button>
      {trail}
    </li>
  );
}
