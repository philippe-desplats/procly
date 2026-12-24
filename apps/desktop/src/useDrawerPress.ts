import { useEffect, useRef, type RefObject } from "react";

/**
 * Whether the developer last pressed in the Output drawer. WebKit on macOS, the engine of the window, gives no focus to a
 * clicked button, so with the focus on nothing this is what tells whether the keys are for the list or for the drawer.
 */
export function useDrawerPress(): RefObject<boolean> {
  const inDrawer = useRef(false);
  useEffect(() => {
    const pressed = (event: MouseEvent): void => {
      inDrawer.current = event.target instanceof Element && event.target.closest(".drawer") !== null;
    };
    window.addEventListener("mousedown", pressed, true);
    return () => {
      window.removeEventListener("mousedown", pressed, true);
    };
  }, []);
  return inDrawer;
}
