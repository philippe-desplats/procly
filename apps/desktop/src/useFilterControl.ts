import { useCallback, useEffect, useMemo, useRef, useState, type RefObject } from "react";
import { flushSync } from "react-dom";

import type { FilterControl } from "./filter";
import { useDrawerPress } from "./useDrawerPress";

/** The buttons of the list that pick an item, the tiles and the rows. */
const PICKERS = "[data-picker]";

/** Whether `target` takes what is typed for itself, so that a letter there is not for the filter. */
function isField(target: EventTarget | null): boolean {
  return target instanceof Element && target.matches("input, textarea, select, [contenteditable]");
}

/**
 * The filter of the screen, and the keys that drive it: a letter typed on the list goes to its field, and Escape clears
 * it. `list` is the pane that holds the items. A screen with no field has no filter, so the keys do nothing there, nor
 * do they under a sheet, which owns them while it is open. An open menu takes its Escape before the filter does.
 */
export function useFilterControl(list: RefObject<HTMLElement | null>): FilterControl & { reset: () => void } {
  const [text, setText] = useState("");
  const field = useRef<HTMLInputElement>(null);
  const origin = useRef<Element | null>(null);
  const inDrawer = useDrawerPress();

  const reset = useCallback(() => {
    setText("");
  }, []);

  const picked = useCallback(
    (): HTMLElement | null => list.current?.querySelector<HTMLElement>('[aria-pressed="true"]') ?? null,
    [list],
  );

  const leave = useCallback(() => {
    // Drawn at once, so that an item the filter had hidden is there to take the focus.
    flushSync(reset);
    const back = origin.current;
    const to = back instanceof HTMLElement && back.isConnected ? back : picked();
    if (to === null) {
      field.current?.blur();
    } else {
      to.focus();
    }
  }, [reset, picked]);

  const enterList = useCallback(() => {
    const item = picked() ?? list.current?.querySelector<HTMLElement>(PICKERS);
    item?.focus();
    item?.click();
  }, [list, picked]);

  useEffect(() => {
    const pressed = (event: KeyboardEvent): void => {
      const input = field.current;
      if (input === null || event.metaKey || event.ctrlKey || event.altKey) {
        return;
      }
      if (document.querySelector('[role="dialog"]') !== null) {
        return;
      }
      const { key, target } = event;
      if (key === "Escape") {
        // An open menu closes first, and leaves the filter the next Escape.
        if (document.querySelector('[role="menu"]') !== null) {
          return;
        }
        if (target === input) {
          event.preventDefault();
          leave();
        } else if (input.value !== "") {
          event.preventDefault();
          reset();
        }
        return;
      }
      // A letter, not a space, which presses the button that has the focus.
      if (key.length !== 1 || !/\S/.test(key)) {
        return;
      }
      const onList =
        target === document.body
          ? !inDrawer.current
          : target instanceof Node && list.current?.contains(target) === true && !isField(target);
      if (onList) {
        event.preventDefault();
        input.focus();
        setText((held) => held + key);
      }
    };
    // In the capture phase, before a sheet closes on its Escape: by the time the event bubbles here the webview may have
    // drawn the screen without it.
    window.addEventListener("keydown", pressed, true);
    return () => {
      window.removeEventListener("keydown", pressed, true);
    };
  }, [list, inDrawer, leave, reset]);

  return useMemo(
    () => ({
      text,
      query: text.trim(),
      field,
      write: setText,
      cameFrom: (element: Element | null) => {
        origin.current = element;
      },
      leave,
      enterList,
      reset,
    }),
    [text, leave, enterList, reset],
  );
}
