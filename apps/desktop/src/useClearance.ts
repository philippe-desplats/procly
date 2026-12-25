import { useLayoutEffect, type RefObject } from "react";

/** The air left between the line and what was scrolled to under it, in pixels. */
const AIR = 8;

/**
 * Keeps what the pane of `bar` scrolls to clear of it: the title line sticks over the top of its pane, and its height
 * changes with the width of the window and what it says, so the scroll padding follows it rather than guess it.
 */
export function useClearance(bar: RefObject<HTMLElement | null>): void {
  useLayoutEffect(() => {
    const line = bar.current;
    const pane = line?.closest<HTMLElement>(".pane");
    if (!line || !pane) {
      return;
    }
    const follow = (): void => {
      pane.style.scrollPaddingTop = `${String(line.offsetHeight + AIR)}px`;
    };
    follow();
    // jsdom has none, and the one test that needs it brings its own.
    const watcher = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(follow);
    watcher?.observe(line);
    return () => {
      watcher?.disconnect();
      pane.style.removeProperty("scroll-padding-top");
    };
  }, [bar]);
}
