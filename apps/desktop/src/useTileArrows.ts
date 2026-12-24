import { useEffect, type RefObject } from "react";

import { isArrow, neighbour } from "./tile-grid";
import { useDrawerPress } from "./useDrawerPress";

/** What the arrows move between: the tiles, and the lines of Needs you over those of the Overview. */
const ITEMS = ".tile-select, .needs-line .item-select";

/**
 * Moves from a tile or a line of `groups` to the one an arrow key points at, picks it and gives it the focus, so that
 * the developer browses without the mouse. It starts from the one that has the focus, or, when nothing has it, from the
 * picked tile: WebKit on macOS, the engine of the window, gives no focus to a clicked button, so a picked tile mostly has
 * none. The arrows are left alone with a modifier, under a sheet, on any other control, and, with the focus on nothing,
 * once the developer pressed in the Output drawer, where they scroll the output.
 */
export function useTileArrows(groups: RefObject<HTMLElement | null>): void {
  const inDrawer = useDrawerPress();
  useEffect(() => {
    const move = (event: KeyboardEvent): void => {
      if (!isArrow(event.key) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) {
        return;
      }
      if (document.querySelector('[role="dialog"]') !== null) {
        return;
      }
      const items = [...(groups.current?.querySelectorAll<HTMLButtonElement>(ITEMS) ?? [])];
      const unfocused = event.target === document.body && !inDrawer.current;
      // A line of Needs you is picked together with its tile, which is where the arrows go on from.
      const from = items.find((item) =>
        unfocused ? item.matches('.tile-select[aria-pressed="true"]') : item === event.target,
      );
      if (from === undefined) {
        return;
      }
      event.preventDefault();
      const to = neighbour(from, items, event.key);
      to?.focus();
      // The focus brings the button into view, the whole tile holds its port pills under it.
      to?.closest("li")?.scrollIntoView?.({ block: "nearest" });
      to?.click();
    };
    window.addEventListener("keydown", move);
    return () => {
      window.removeEventListener("keydown", move);
    };
  }, [groups, inDrawer]);
}
