import { createContext, useContext, type ReactNode } from "react";

import { sameSelection, type Selection } from "./selection";

/** What is selected in the center, and how a row selects itself. The window keeps what its rows and tiles pick. */
export interface SelectionControl {
  selection: Selection | null;
  select: (selection: Selection) => void;
  /** Shows the context menu of a row, which a right-click on it asks for once the row is selected. */
  showMenu: (selection: Selection) => void;
}

export const SelectionContext = createContext<SelectionControl>({
  selection: null,
  select: () => undefined,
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
  const { selection, select, showMenu } = useContext(SelectionContext);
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
        onClick={() => {
          select(target);
        }}
      >
        {children}
      </button>
      {trail}
    </li>
  );
}
