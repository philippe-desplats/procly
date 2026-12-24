import { useEffect, type RefObject } from "react";

import { isArrow, neighbour } from "./tile-grid";

/**
 * Moves from a tile of `groups` to the one an arrow key points at, picks it and gives it the focus, so that the
 * developer browses without the mouse. It starts from the tile that has the focus, or, when nothing has it, from the
 * picked one: WebKit on macOS, the engine of the window, gives no focus to a clicked button, so a picked tile mostly has
 * none. The arrows are left alone with a modifier, under a sheet, on any other control, and, with the focus on nothing,
 * once the developer pressed in the Output drawer, where they scroll the output.
 */
export function useTileArrows(groups: RefObject<HTMLElement | null>): void {
  useEffect(() => {
    let inDrawer = false;
    const pressed = (event: MouseEvent): void => {
      inDrawer = event.target instanceof Element && event.target.closest(".drawer") !== null;
    };
    const move = (event: KeyboardEvent): void => {
      if (!isArrow(event.key) || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) {
        return;
      }
      if (document.querySelector('[role="dialog"]') !== null) {
        return;
      }
      const tiles = [...(groups.current?.querySelectorAll<HTMLButtonElement>(".tile-select") ?? [])];
      const unfocused = event.target === document.body && !inDrawer;
      const from = tiles.find((tile) =>
        unfocused ? tile.getAttribute("aria-pressed") === "true" : tile === event.target,
      );
      if (from === undefined) {
        return;
      }
      event.preventDefault();
      const to = neighbour(from, tiles, event.key);
      to?.focus();
      // The focus brings the button into view, the whole tile holds its port pills under it.
      to?.closest("li")?.scrollIntoView?.({ block: "nearest" });
      to?.click();
    };
    window.addEventListener("mousedown", pressed, true);
    window.addEventListener("keydown", move);
    return () => {
      window.removeEventListener("mousedown", pressed, true);
      window.removeEventListener("keydown", move);
    };
  }, [groups]);
}
