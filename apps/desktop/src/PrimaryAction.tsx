import { createContext, useContext, useEffect, useEffectEvent } from "react";
import { createPortal } from "react-dom";

/** Where the bottom bar draws the primary action, `null` while there is no bar. */
export const PrimaryActionSlot = createContext<HTMLElement | null>(null);

/**
 * Whether what a primary action acts on is out of sight, so that there is no action: the bar names nothing and Enter
 * runs nothing.
 */
export const PrimaryActionHidden = createContext(false);

/** The button of a row or tile that is picked: Enter there runs the primary action of what it picked. */
const PICKED = '[data-picker][aria-pressed="true"]';

/** What a primary action acts on: the name of the item and where it runs, the folder of its Worktree. */
export interface ActionTarget {
  name: string;
  where: string;
}

/**
 * The primary action of what is on show, drawn in the bottom bar with what it acts on and its `↵` keycap, and run by
 * Enter. What owns the action renders it, so that what it starts, and how it goes, stay where they are drawn. At most
 * one is rendered. A screen that handles Enter itself gives `listens={false}`, so that the key runs it once.
 *
 * Enter runs it only while nothing has the focus, or the picked row or tile: whatever else has it, a button, a field or
 * the resize handle of the drawer, keeps the key.
 */
export function PrimaryAction({
  label,
  target,
  disabled = false,
  listens = true,
  run,
}: {
  label: string;
  /** What the action acts on, when it acts on the selection. */
  target?: ActionTarget;
  disabled?: boolean;
  listens?: boolean;
  run: () => void;
}) {
  const slot = useContext(PrimaryActionSlot);
  const hidden = useContext(PrimaryActionHidden);

  const onKey = useEffectEvent((event: KeyboardEvent) => {
    const modified = event.metaKey || event.ctrlKey || event.shiftKey || event.altKey;
    // A sheet takes the keys.
    if (
      event.key !== "Enter" ||
      modified ||
      event.repeat ||
      document.querySelector('[role="dialog"]') !== null
    ) {
      return;
    }
    const focused = event.target;
    if (focused !== document.body && !(focused instanceof Element && focused.matches(PICKED))) {
      return;
    }
    // Or the picked button would be pressed too.
    event.preventDefault();
    if (!disabled) {
      run();
    }
  });
  useEffect(() => {
    if (!listens || hidden) {
      return undefined;
    }
    const listen = (event: KeyboardEvent): void => {
      onKey(event);
    };
    window.addEventListener("keydown", listen);
    return () => {
      window.removeEventListener("keydown", listen);
    };
  }, [listens, hidden]);

  if (slot === null || hidden) {
    return null;
  }
  return createPortal(
    <>
      {target === undefined ? null : (
        <span className="action-bar-target mono" title={`${target.name} · ${target.where}`}>
          <span>{target.name}</span>
          <span>{` · ${target.where}`}</span>
        </span>
      )}
      <button
        type="button"
        className="button action-bar-run"
        aria-keyshortcuts="Enter"
        disabled={disabled}
        onClick={run}
      >
        {label}
        <kbd aria-hidden="true">↵</kbd>
      </button>
    </>,
    slot,
  );
}
