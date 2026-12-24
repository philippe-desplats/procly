import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

import { ToolButton } from "./ToolButton";

/** The height of a collapsed drawer, which is its bar alone, as the stylesheet draws it. */
const BAR = 38;
/** The least height of an open drawer, which leaves room under its bar for the header and some lines. */
const LEAST = 200;
/** What an open drawer always leaves above it, for the title line of the screen and the first items of its list. */
const CENTER = 200;
/** The height of the bottom bar of the window, under the drawer, as the stylesheet draws it. */
const BOTTOM_BAR = 36;
/** Dragged under this height, the drawer collapses. */
const COLLAPSES = 100;
/** How far one press of an arrow key moves the edge. */
const STEP = 24;
/** How far the handle of the drawer reaches over the center, above its top edge. */
const HANDLE = 4;
/** How long the drawer waits before it covers the row just clicked: the time left for a 2nd click, that of macOS. */
const SECOND_CLICK = 500;
/**
 * The part of the window an open drawer takes until the developer sizes it: about a third for its header and its
 * output, and the rest for its bar. Measured so that the output keeps the height the right inspector gave it.
 */
const SHARE = 0.4;

function followResize(changed: () => void): () => void {
  window.addEventListener("resize", changed);
  return () => {
    window.removeEventListener("resize", changed);
  };
}

/** The height of the window, which the drawer is drawn again for when it changes. */
function useWindowHeight(): number {
  return useSyncExternalStore(followResize, () => window.innerHeight);
}

/** The most an open drawer takes of a window `within` px high. */
function highest(within: number): number {
  return Math.max(LEAST, within - BOTTOM_BAR - CENTER);
}

/** `height` within the bounds of an open drawer in a window `within` px high. */
function bounded(height: number, within: number): number {
  return Math.round(Math.min(highest(within), Math.max(LEAST, height)));
}

/** Whether the Output drawer is open and how tall, and what changes it. */
export interface DrawerControl {
  open: boolean;
  /** The height it is drawn at while it is open, in the window as it is now. */
  height: number;
  /** The most it can be given in the window as it is now. */
  highest: number;
  show: () => void;
  hide: () => void;
  toggle: () => void;
  resize: (height: number) => void;
  /**
   * Told of the row the developer picks, before the pick. Once the drawer opens, the list scrolls so that the row stays
   * in view above it. A row `clicked` that the drawer would cover stays where it is until a 2nd click can no longer come.
   */
  keep: (row: Element, clicked: boolean) => void;
  /** Stops waiting for a 2nd click, which has come. */
  release: () => void;
}

/**
 * The state of the Output drawer, which the window keeps from one screen to another. Until the developer shows or hides
 * it, it opens by itself on the item picked while something fails, and it is collapsed when nothing fails. It then stays
 * open as long as the same item is picked, so that a Restart that works or a Mark as Seen does not take away the output
 * being read. `item` tells the item picked from another, `failing` says whether a failure is not Seen.
 */
export function useDrawer(item: string | null, failing: boolean): DrawerControl {
  const [chosen, setChosen] = useState<boolean | null>(null);
  // What the developer gave it, kept as it is when the window gets too low for it.
  const [given, setGiven] = useState<number | null>(null);
  const within = useWindowHeight();
  const height = bounded(given ?? within * SHARE, within);
  const [openedOn, setOpenedOn] = useState<string | null>(null);
  // Kept while rendering, as React advises for state that follows a prop.
  const next = item !== null && (failing || openedOn === item) ? item : null;
  if (next !== openedOn) {
    setOpenedOn(next);
  }
  // A click that waits for its 2nd one holds back the drawer that would open by itself over the row.
  const [waiting, setWaiting] = useState<{ row: Element } | null>(null);
  const open = chosen ?? (waiting === null && next !== null);
  // The row just picked, until the drawer has opened over the list or stayed as it was.
  const picked = useRef<Element | null>(null);

  const release = useCallback(() => {
    setWaiting(null);
  }, []);
  useEffect(() => {
    if (waiting === null) {
      return undefined;
    }
    const timer = setTimeout(release, SECOND_CLICK);
    return () => {
      clearTimeout(timer);
    };
  }, [waiting, release]);
  useLayoutEffect(() => {
    if (waiting === null && picked.current !== null) {
      if (open) {
        // The whole tile holds its port pills under its button.
        (picked.current.closest("li") ?? picked.current).scrollIntoView({ block: "nearest" });
      }
      picked.current = null;
    }
  });
  const keep = useCallback(
    (row: Element, clicked: boolean) => {
      if (!open) {
        picked.current = row;
        const top = window.innerHeight - BOTTOM_BAR - height;
        const covered = row.getBoundingClientRect().bottom > top - HANDLE;
        setWaiting(clicked && covered ? { row } : null);
      }
    },
    [open, height],
  );

  const show = useCallback(() => {
    setChosen(true);
  }, []);
  const hide = useCallback(() => {
    setChosen(false);
  }, []);
  const resize = useCallback((asked: number) => {
    setGiven(bounded(asked, window.innerHeight));
  }, []);
  return useMemo(
    () => ({
      open,
      height,
      highest: highest(within),
      show,
      hide,
      toggle: open ? hide : show,
      resize,
      keep,
      release,
    }),
    [open, height, within, show, hide, resize, keep, release],
  );
}

/** Where the content of the drawer puts its tools, in the bar, which stays as it is when another item is picked. */
const ToolsSlot = createContext<HTMLElement | null>(null);

/**
 * The Output drawer, docked under the center: its handle, its bar, which holds `tabs`, the tools of the content and the
 * button that shows or hides the rest, then what `children` puts under the bar.
 */
export function Drawer({
  drawer,
  tabs,
  children,
}: {
  drawer: DrawerControl;
  tabs: ReactNode;
  children: ReactNode;
}) {
  const [slot, setSlot] = useState<HTMLElement | null>(null);
  const action = drawer.open ? "Hide Output" : "Show Output";
  return (
    <section
      aria-label="Output"
      className="drawer"
      style={drawer.open ? { height: drawer.height } : undefined}
    >
      <ResizeHandle drawer={drawer} />
      <div className="drawer-bar">
        {tabs}
        <div className="drawer-tools">
          <div className="drawer-slot" ref={setSlot} />
          <ToolButton
            icon={drawer.open ? "hide" : "show"}
            label={action}
            title={`${action} ⌘J`}
            onClick={drawer.toggle}
          />
        </div>
      </div>
      <ToolsSlot.Provider value={slot}>{children}</ToolsSlot.Provider>
    </section>
  );
}

/** The top edge of the drawer, which the pointer drags and the arrow keys move. */
function ResizeHandle({ drawer }: { drawer: DrawerControl }) {
  const drag = useRef<{ from: number; height: number } | null>(null);
  const height = drawer.open ? drawer.height : BAR;
  const release = (): void => {
    drag.current = null;
  };
  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize Output"
      aria-valuemin={BAR}
      aria-valuemax={drawer.highest}
      aria-valuenow={height}
      tabIndex={0}
      className="drawer-handle"
      onKeyDown={(event) => {
        if (event.key !== "ArrowUp" && event.key !== "ArrowDown") {
          return;
        }
        event.preventDefault();
        if (drawer.open) {
          drawer.resize(height + (event.key === "ArrowUp" ? STEP : -STEP));
        } else if (event.key === "ArrowUp") {
          drawer.show();
        }
      }}
      onDoubleClick={drawer.toggle}
      onPointerDown={(event) => {
        if (event.button === 0) {
          event.currentTarget.setPointerCapture(event.pointerId);
          drag.current = { from: event.clientY, height };
        }
      }}
      onPointerMove={(event) => {
        if (drag.current === null) {
          return;
        }
        const asked = drag.current.height + drag.current.from - event.clientY;
        if (asked < COLLAPSES) {
          drawer.hide();
        } else {
          drawer.show();
          drawer.resize(asked);
        }
      }}
      onPointerUp={release}
      onPointerCancel={release}
    />
  );
}

/**
 * What the drawer holds for one item: the tools of its output, in the bar, then its body. A collapsed drawer hides the
 * body and keeps it mounted: Restart, Stop and Find in Output of the menu bar are carried out by what it holds.
 */
export function DrawerContent({
  drawer,
  tools,
  children,
}: {
  drawer: DrawerControl;
  tools?: ReactNode;
  children: ReactNode;
}) {
  const slot = useContext(ToolsSlot);
  return (
    <>
      {slot === null || tools === undefined ? null : createPortal(tools, slot)}
      <div className="drawer-body" hidden={!drawer.open}>
        {children}
      </div>
    </>
  );
}
