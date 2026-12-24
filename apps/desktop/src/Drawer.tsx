import { useCallback, useMemo, useRef, useState, type ReactNode } from "react";

/** The height of a collapsed drawer, which is its bar alone, as the stylesheet draws it. */
const BAR = 38;
/** The least height of an open drawer, which leaves room under its bar for the header and some lines. */
const LEAST = 200;
/** What an open drawer always leaves above it, for the title line of the screen and the first items of its list. */
const CENTER = 200;
/** Dragged under this height, the drawer collapses. */
const COLLAPSES = 100;
/** How far one press of an arrow key moves the edge. */
const STEP = 24;

function highest(): number {
  return Math.max(LEAST, window.innerHeight - CENTER);
}

function bounded(height: number): number {
  return Math.round(Math.min(highest(), Math.max(LEAST, height)));
}

/** Whether the Output drawer is open and how tall, and what changes it. */
export interface DrawerControl {
  open: boolean;
  /** The height the developer gave it, `null` while it takes a third of the window. */
  height: number | null;
  show: () => void;
  hide: () => void;
  toggle: () => void;
  resize: (height: number) => void;
}

/**
 * The state of the Output drawer, which the window keeps from one screen to another. Until the developer shows or hides
 * it, it opens by itself on the item picked while something fails, and it is collapsed when nothing fails. It then stays
 * open as long as the same item is picked, so that a Restart that works or a Mark as Seen does not take away the output
 * being read. `item` tells the item picked from another, `failing` says whether a failure is not Seen.
 */
export function useDrawer(item: string | null, failing: boolean): DrawerControl {
  const [chosen, setChosen] = useState<boolean | null>(null);
  const [height, setHeight] = useState<number | null>(null);
  const [openedOn, setOpenedOn] = useState<string | null>(null);
  // Kept while rendering, as React advises for state that follows a prop.
  const next = item !== null && (failing || openedOn === item) ? item : null;
  if (next !== openedOn) {
    setOpenedOn(next);
  }
  const open = chosen ?? next !== null;

  const show = useCallback(() => {
    setChosen(true);
  }, []);
  const hide = useCallback(() => {
    setChosen(false);
  }, []);
  const resize = useCallback((asked: number) => {
    setHeight(bounded(asked));
  }, []);
  return useMemo(
    () => ({
      open,
      height,
      show,
      hide,
      toggle: open ? hide : show,
      resize,
    }),
    [open, height, show, hide, resize],
  );
}

/** The Output drawer, docked under the center: its handle, then what `children` puts in its bar and under it. */
export function Drawer({ drawer, children }: { drawer: DrawerControl; children: ReactNode }) {
  return (
    <section
      aria-label="Output"
      className={drawer.open ? "drawer drawer-open" : "drawer"}
      style={drawer.open && drawer.height !== null ? { height: drawer.height } : undefined}
    >
      <ResizeHandle drawer={drawer} />
      {children}
    </section>
  );
}

/** The top edge of the drawer, which the pointer drags and the arrow keys move. */
function ResizeHandle({ drawer }: { drawer: DrawerControl }) {
  const drag = useRef<{ from: number; height: number } | null>(null);
  const height = drawer.open ? bounded(drawer.height ?? window.innerHeight / 3) : BAR;
  const release = (): void => {
    drag.current = null;
  };
  return (
    <div
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize Output"
      aria-valuemin={BAR}
      aria-valuemax={highest()}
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
 * What the drawer holds for one item: its bar, with the name of the item, the tools of its output and the button that
 * shows or hides the rest, then its body. A collapsed drawer hides the body and keeps it mounted: Restart, Stop and
 * Find in Output of the menu bar are carried out by what it holds.
 */
export function DrawerContent({
  drawer,
  label,
  tools,
  children,
}: {
  drawer: DrawerControl;
  label: ReactNode;
  tools?: ReactNode;
  children: ReactNode;
}) {
  const action = drawer.open ? "Hide Output" : "Show Output";
  return (
    <>
      <div className="drawer-bar">
        <div className="drawer-label">{label}</div>
        <div className="drawer-tools">
          {tools}
          <button type="button" className="button" title={`${action} ⌘J`} onClick={drawer.toggle}>
            {action}
          </button>
        </div>
      </div>
      <div className="drawer-body" hidden={!drawer.open}>
        {children}
      </div>
    </>
  );
}
