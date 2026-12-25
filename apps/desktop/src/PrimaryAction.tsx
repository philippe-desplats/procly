import { createContext, useContext, useEffect, useEffectEvent, useRef, useState } from "react";
import { createPortal } from "react-dom";

import { worktreeNamer } from "./labels";
import type { RepositoryStatus } from "./protocol/RepositoryStatus";
import { PICKER } from "./selectable";

/** The primary action as something other than the bar offers it: what it is called and what runs it. */
export interface NamedAction {
  label: string;
  run: () => void;
}

/**
 * Where the bottom bar draws the primary action, `element`, `null` while there is no bar or while it shows none, and
 * `name`, told the primary action on show, `null` once there is none.
 */
export const PrimaryActionSlot = createContext<{
  element: HTMLElement | null;
  name: (named: NamedAction | null) => void;
}>({ element: null, name: () => undefined });

/**
 * Whether what a primary action acts on is out of sight, so that there is no action: the bar names nothing and Enter
 * runs nothing.
 */
export const PrimaryActionHidden = createContext(false);

/** The button of a row or tile that is picked: Enter there runs the primary action of what it picked. */
const PICKED = `${PICKER}[aria-pressed="true"]`;

/** The Repositories on show, which say how the bars and the drawer name a Worktree. */
export const ShownRepositories = createContext<RepositoryStatus[]>([]);

/** What names the directory at a path: the name of the Worktree there, or the path when it is none. */
export function useWorktreeName(): (path: string) => string {
  return worktreeNamer(useContext(ShownRepositories));
}

/**
 * What a primary action acts on: the name of the item and the directory it runs in, which the bar writes as the name of
 * the Worktree there, or whole when it is none.
 */
export interface ActionTarget {
  name: string;
  where: string;
}

/** Enter is for the action while nothing has the focus, or the picked row or tile. */
function onSelection(focused: Element): boolean {
  return focused === document.body || focused.matches(PICKED);
}

/**
 * The primary action of what is on show, drawn in the bottom bar with what it acts on and its `↵` keycap, and run by
 * Enter. What owns the action renders it, so that what it starts, and how it goes, stay where they are drawn. At most
 * one is rendered. A screen that handles Enter itself gives `listens={false}`, so that the key runs it once, and
 * `runsAt`, where its Enter runs it.
 *
 * Enter runs it only while nothing has the focus, or the picked row or tile: whatever else has it, a button, a field or
 * the resize handle of the drawer, keeps the key. The keycap shows only while Enter would run it.
 */
export function PrimaryAction({
  label,
  target,
  disabled = false,
  listens = true,
  runsAt = onSelection,
  run,
}: {
  label: string;
  /** What the action acts on, when it acts on the selection. */
  target?: ActionTarget;
  disabled?: boolean;
  listens?: boolean;
  runsAt?: (focused: Element) => boolean;
  run: () => void;
}) {
  const { element: slot, name } = useContext(PrimaryActionSlot);
  const hidden = useContext(PrimaryActionHidden);
  const nameOf = useWorktreeName();
  // The named action runs the newest `run`, which may be long after it was named.
  const latest = useRef(run);
  useEffect(() => {
    latest.current = run;
  });
  useEffect(() => {
    // An action out of sight is named to nobody, so that the Actions panel does not offer it first.
    if (hidden) {
      return undefined;
    }
    name({
      label,
      run: () => {
        latest.current();
      },
    });
    return () => {
      name(null);
    };
  }, [name, label, hidden]);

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
    if (!(event.target instanceof Element && runsAt(event.target))) {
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

  const button = useRef<HTMLButtonElement>(null);
  const [enterRuns, setEnterRuns] = useState(true);
  const follow = useEffectEvent(() => {
    const focused = document.activeElement ?? document.body;
    // On its own button, Enter presses it.
    setEnterRuns(focused === button.current || runsAt(focused));
  });
  // After each render too: what is picked may have changed with the focus where it was.
  useEffect(() => {
    follow();
  });
  useEffect(() => {
    const moved = (): void => {
      follow();
    };
    document.addEventListener("focusin", moved);
    document.addEventListener("focusout", moved);
    return () => {
      document.removeEventListener("focusin", moved);
      document.removeEventListener("focusout", moved);
    };
  }, []);

  if (slot === null || hidden) {
    return null;
  }
  const place = target === undefined ? "" : nameOf(target.where);
  return createPortal(
    <>
      {target === undefined ? null : (
        <span className="action-bar-target mono" title={`${target.name} · ${place}`}>
          <span>{target.name}</span>
          {/* Cut from its start, where a path is the least telling, its slashes not following. */}
          <span>
            <bdi dir="ltr">{` · ${place}`}</bdi>
          </span>
        </span>
      )}
      <button
        ref={button}
        type="button"
        className="button action-bar-run"
        aria-keyshortcuts={enterRuns ? "Enter" : undefined}
        disabled={disabled}
        onClick={run}
      >
        {label}
        {enterRuns ? <kbd aria-hidden="true">↵</kbd> : null}
      </button>
    </>,
    slot,
  );
}
