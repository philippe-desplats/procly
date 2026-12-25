import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";

import { useMenuChoice } from "./menu";
import { useFailed } from "./needs-you";
import { failureKeyOf, stateOf } from "./SelectedPanel";
import { sameSelection, type Selection } from "./selection";
import { StateGlyph } from "./StateMark";
import type { OutputTab } from "./tabs";

/** The least width of a tab, 136 px as the stylesheet draws it, with the gap after it. */
const SLOT = 138;
/** The room the "+N" button takes at the end of the strip. */
const MORE = 46;
/** A name longer than this, such as the command of a Job, leaves room in its label for where it runs. */
const LONG_NAME = 15;

interface TabActions {
  /** Picks the item of a tab, going to the screen that lists it when the one on show does not. */
  onOpen: (tab: OutputTab) => void;
  onPin: (selection: Selection) => void;
  onClose: (selection: Selection) => void;
}

/** The tabs of the Output drawer, in its bar. The one whose item is picked is selected. */
export function OutputTabs({
  tabs,
  selection,
  onOpen,
  onPin,
  onClose,
}: { tabs: OutputTab[]; selection: Selection | null } & TabActions) {
  const [strip, setStrip] = useState<HTMLDivElement | null>(null);
  const width = useWidth(strip);
  const isActive = (tab: OutputTab): boolean => sameSelection(selection, tab.selection);
  const [visible, hidden] = fitted(tabs, width, isActive);
  // The item whose tab takes the focus of a tab just closed, once the strip is drawn without it.
  const focusOn = useRef<Selection | null>(null);
  useLayoutEffect(() => {
    const target = focusOn.current;
    if (target !== null) {
      focusOn.current = null;
      const place = visible.findIndex((tab) => sameSelection(target, tab.selection));
      strip?.querySelectorAll<HTMLElement>('[role="tab"]')[Math.max(0, place)]?.focus();
    }
  });
  // Closing the tab on show leaves the pick to the pinned one before it, or to the one after. With none left, the item
  // stays picked and its Output moves to the preview tab.
  const close = (tab: OutputTab): void => {
    // The tab on show is pinned here, so there is no preview tab among its neighbours.
    const at = tabs.indexOf(tab);
    const next = tabs[at - 1] ?? tabs[at + 1];
    // The cross goes with its tab, so the focus moves to the tab before it in the bar. With none, it goes to the first one
    // then drawn: the next one, one that comes from behind +N, or the preview tab the item is left with.
    focusOn.current = (visible[visible.indexOf(tab) - 1] ?? tab).selection;
    onClose(tab.selection);
    if (isActive(tab) && next !== undefined) {
      onOpen(next);
    }
  };
  return (
    <div ref={setStrip} className={tabs.length === 0 ? "drawer-tabs drawer-none" : "drawer-tabs"}>
      {tabs.length === 0 ? (
        "Output"
      ) : (
        <div role="tablist" aria-label="Followed items" className="drawer-tablist">
          {visible.map((tab) => (
            <Tab
              key={JSON.stringify(tab.selection)}
              tab={tab}
              active={isActive(tab)}
              onOpen={onOpen}
              onPin={onPin}
              onClose={() => {
                close(tab);
              }}
            />
          ))}
        </div>
      )}
      {hidden.length === 0 ? null : <MoreTabs tabs={hidden} onOpen={onOpen} />}
    </div>
  );
}

/**
 * The tabs that fit in a strip `width` px wide, each at its least width, and those that do not. The tab on show takes
 * the last place when it would be left out. Nothing is left out while the width is not known.
 */
function fitted(
  tabs: OutputTab[],
  width: number,
  isActive: (tab: OutputTab) => boolean,
): [visible: OutputTab[], hidden: OutputTab[]] {
  if (width === 0 || tabs.length * SLOT <= width) {
    return [tabs, []];
  }
  const count = Math.max(1, Math.floor((width - MORE) / SLOT));
  let visible = tabs.slice(0, count);
  const active = tabs.find(isActive);
  if (active !== undefined && !visible.includes(active)) {
    visible = [...visible.slice(0, count - 1), active];
  }
  return [visible, tabs.filter((tab) => !visible.includes(tab))];
}

/** The width of `element`, read again whenever it or the window changes size. */
function useWidth(element: HTMLElement | null): number {
  const [width, setWidth] = useState(0);
  useLayoutEffect(() => {
    if (element === null) {
      return undefined;
    }
    const measure = (): void => {
      setWidth(element.clientWidth);
    };
    measure();
    window.addEventListener("resize", measure);
    // The tools beside the strip change its width without the window changing. jsdom has no ResizeObserver.
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    observer?.observe(element);
    return () => {
      window.removeEventListener("resize", measure);
      observer?.disconnect();
    };
  }, [element]);
  return width;
}

/**
 * The label of a tab: the glyph of its state, its name, then where it runs. When it is cut, the start of where it runs
 * goes first, so that the end that tells the tab apart stays.
 */
function Label({ tab }: { tab: OutputTab }) {
  const failed = useFailed(failureKeyOf(tab.item));
  const state = stateOf(tab.item, failed);
  const head = tab.where.slice(0, tab.where.length - tab.tail.length);
  return (
    <>
      <StateGlyph tone={state.tone} glyph={state.glyph} />
      <span className="drawer-tab-label">
        <span
          className={[
            "mono drawer-tab-name",
            ...(tab.tail === "" ? [] : ["drawer-tab-twin"]),
            ...(tab.name.length > LONG_NAME ? ["drawer-tab-long"] : []),
          ].join(" ")}
        >
          {tab.name}
        </span>
        <span className="drawer-tab-where drawer-tab-dot">{" · "}</span>
        {head === "" ? null : <span className="drawer-tab-where drawer-tab-head">{head}</span>}
        <span className="drawer-tab-where drawer-tab-tail">{tab.tail}</span>
      </span>
    </>
  );
}

/** A tab: the button that picks its item, then the one that pins the preview tab or closes a pinned one. */
function Tab({
  tab,
  active,
  onOpen,
  onPin,
  onClose,
}: {
  tab: OutputTab;
  active: boolean;
  onOpen: (tab: OutputTab) => void;
  onPin: (selection: Selection) => void;
  onClose: () => void;
}) {
  const label = `${tab.name} · ${tab.where}`;
  return (
    <div role="presentation" className={tab.pinned ? "drawer-tab" : "drawer-tab drawer-tab-preview"}>
      <button
        type="button"
        role="tab"
        aria-selected={active}
        className="drawer-tab-main"
        title={tab.pinned ? label : `${label}, preview, double click to keep it open`}
        onClick={() => {
          onOpen(tab);
        }}
        onDoubleClick={() => {
          onPin(tab.selection);
        }}
      >
        <Label tab={tab} />
      </button>
      <button
        type="button"
        className="drawer-tab-control"
        aria-label={tab.pinned ? `Close ${label}` : `Keep ${label} open`}
        title={tab.pinned ? "Close this tab" : "Keep this tab open"}
        onClick={() => {
          if (tab.pinned) {
            onClose();
          } else {
            onPin(tab.selection);
          }
        }}
      >
        <svg viewBox="0 0 16 16" aria-hidden="true">
          <path d={tab.pinned ? CLOSE : PIN} />
        </svg>
      </button>
    </div>
  );
}

/** The "+N" button of the tabs that do not fit, and the menu that lists them over the screen. */
function MoreTabs({ tabs, onOpen }: { tabs: OutputTab[]; onOpen: (tab: OutputTab) => void }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) {
      return undefined;
    }
    menu.current?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    const outside = (event: PointerEvent): void => {
      if (!box.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    // The open menu takes its Escape wherever the focus is, a sheet over it takes it first.
    const escape = (event: globalThis.KeyboardEvent): void => {
      if (event.key === "Escape" && document.querySelector('[role="dialog"]') === null) {
        event.preventDefault();
        setOpen(false);
        button.current?.focus();
      }
    };
    document.addEventListener("pointerdown", outside);
    // In the capture phase, while a sheet that closes on this key is still there to be seen.
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open]);
  const close = (): void => {
    setOpen(false);
    button.current?.focus();
  };
  // ⌘K is no press outside, and the Actions panel would open over the menu. The focus goes to +N before the panel reads
  // where to give it back.
  useMenuChoice((choice) => {
    if (choice === "actions" && open) {
      close();
    }
  });
  const onKeyDown = (event: KeyboardEvent): void => {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") {
      return;
    }
    event.preventDefault();
    const entries = [...(menu.current?.querySelectorAll<HTMLElement>('[role="menuitem"]') ?? [])];
    const at = entries.indexOf(document.activeElement as HTMLElement);
    const step = event.key === "ArrowDown" ? 1 : -1;
    entries[(at + step + entries.length) % entries.length]?.focus();
  };
  const failed = tabs.filter((tab) => tab.unseen).length;
  const count = `${String(tabs.length)} more ${tabs.length === 1 ? "tab" : "tabs"}`;
  // A failure the developer has not seen stays in sight while its tab is not.
  const name = failed === 0 ? count : `${count}, ${String(failed)} with an unseen failure`;
  return (
    <div ref={box} className="drawer-more">
      <button
        ref={button}
        type="button"
        className="drawer-more-button"
        aria-label={name}
        title={name}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => {
          setOpen(!open);
        }}
      >
        {failed === 0 ? null : <StateGlyph tone="fail" glyph="failure" />}
        {`+${String(tabs.length)}`}
      </button>
      {open ? (
        <div ref={menu} role="menu" aria-label={count} className="drawer-menu" onKeyDown={onKeyDown}>
          {tabs.map((tab) => (
            <button
              key={JSON.stringify(tab.selection)}
              type="button"
              role="menuitem"
              tabIndex={-1}
              onClick={() => {
                close();
                onOpen(tab);
              }}
            >
              <Label tab={tab} />
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

/** The cross that closes a pinned tab and the pin that keeps the preview one, on a 16 by 16 grid. */
const CLOSE = "M4.5 4.5l7 7M11.5 4.5l-7 7";
const PIN = "M5.5 2.25h5M6.5 2.25v3.5L4.5 9h7L9.5 5.75v-3.5M8 9v4.75";
