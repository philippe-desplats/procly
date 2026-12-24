import { createContext, useContext, useEffect, useRef, type ReactNode } from "react";

import { sameSelection, type Selection } from "./selection";

/** The button of a row or a tile that picks its item. */
const PICKER = "[data-picker]";

/**
 * The 2nd click of a double click that started on a row or a tile reaches it or nothing: the drawer opens over the list
 * and the list scrolls, and neither may let that click act on what came under the pointer, such as the Stop of the
 * drawer. A system may allow longer between the 2 clicks than the drawer waits. `onStray` is told of a double click
 * that ended elsewhere.
 */
export function useRowDoubleClick(onStray: () => void): void {
  // The row or tile where the clicks under way started, `null` when they started elsewhere.
  const row = useRef<Element | null>(null);
  useEffect(() => {
    const guard = (event: MouseEvent): void => {
      const target = event.target as Element;
      if (event.detail <= 1) {
        if (event.type === "mousedown") {
          row.current = target.closest(PICKER);
        }
      } else if (row.current !== null && !row.current.contains(target)) {
        event.preventDefault();
        event.stopPropagation();
        if (event.type === "dblclick") {
          onStray();
        }
      }
    };
    // Caught on their way down, before what they would reach.
    const types = ["mousedown", "mouseup", "click", "dblclick"] as const;
    for (const type of types) {
      window.addEventListener(type, guard, true);
    }
    return () => {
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
  /** Told of a row about to be picked, and whether a click picks it, so that the Output drawer does not cover it. */
  keep: (row: Element, clicked: boolean) => void;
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
        keep(event.currentTarget.querySelector(PICKER) ?? event.currentTarget, false);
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
          // A key that presses a button clicks it too, with no count of clicks.
          keep(event.currentTarget, event.detail > 0);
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
