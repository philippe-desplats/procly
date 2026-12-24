import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";

import type { PanelAction, PanelSection } from "./panel-actions";
import { rank, type Ranked } from "./rank";

/** What opens and closes the panel with a click, so a press there is not one outside the panel. */
const TRIGGER = "[data-actions-trigger]";

/** The entries of one group as the panel draws them. */
interface Group {
  title: string;
  entries: (Ranked<PanelAction> & { sub: string | undefined })[];
}

/** The sections as they are while nothing is typed, else the entries of all of them that answer, best first. */
function groupsOf(sections: PanelSection[], query: string): Group[] {
  if (query.trim() === "") {
    return sections.map(({ title, actions }) => ({
      title,
      entries: actions.map((entry) => ({ entry, letters: [], held: false, sub: entry.sub })),
    }));
  }
  // A result says which section it comes from.
  const all = sections.flatMap((section) =>
    section.actions.map((action) => ({ ...action, sub: action.sub ?? section.from })),
  );
  const results = rank(query, all).map((ranked) => ({ ...ranked, sub: ranked.entry.sub }));
  return results.length === 0 ? [] : [{ title: "Results", entries: results }];
}

/** The label with the letters that answer the query set apart. */
function marked(label: string, letters: number[]): ReactNode {
  if (letters.length === 0) {
    return label;
  }
  // The index of a letter in its label is its identity.
  return [...label].map((letter, at) => (letters.includes(at) ? <b key={at}>{letter}</b> : letter));
}

/** The stretches of text selected in the page, none for a caret or a selection inside a field. */
function selectedText(): Range[] {
  const selection = document.getSelection();
  return Array.from({ length: selection?.rangeCount ?? 0 }, (_, at) =>
    selection!.getRangeAt(at).cloneRange(),
  );
}

/** Selects `ranges` again. */
function selectAgain(ranges: Range[]): void {
  const selection = document.getSelection();
  if (ranges.length === 0 || selection === null) {
    return;
  }
  selection.removeAllRanges();
  for (const range of ranges) {
    selection.addRange(range);
  }
}

/**
 * The one Actions panel of the window, anchored at its bottom right. The field takes the focus and keeps it: typing
 * ranks the entries, the arrows move the highlight, Enter runs the highlighted entry and Escape closes. Closed with the
 * keyboard, or by what an entry ran, it gives the focus back to what had it, and the text selected in the page, which
 * the field had taken. It gives both back before the entry runs, so that a sheet the entry opens knows where the focus
 * returns. `onClose` takes it off the screen.
 * `barActs` says whether the bottom bar names what Enter does: while it names nothing, Enter after ⌘K does nothing
 * either, until the developer moves onto an entry or types.
 */
export function ActionsPanel({
  sections,
  barActs,
  onClose,
}: {
  sections: PanelSection[];
  barActs: boolean;
  onClose: () => void;
}) {
  const [query, setQuery] = useState("");
  // The entry the developer moved to, by id, so that a new answer of the Daemon never moves Enter to another one.
  const [moved, setMoved] = useState<string | null>(null);
  const dialog = useRef<HTMLDivElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const [previous] = useState(() => document.activeElement);
  // Read before the field takes the focus, so that `⌘C` copies it again afterwards.
  const [text] = useState(selectedText);
  const givesBack = useRef(true);
  const id = useId();

  const groups = groupsOf(sections, query);
  const rows = groups.flatMap((group) => group.entries);
  const entries = rows.map(({ entry }) => entry);
  // A held entry ranks last, so when it comes first there is nothing else.
  const onlyHeld = rows[0]?.held === true;
  // Enter runs the highlighted entry, so none is highlighted by itself when only a held one answers, nor in the
  // sections while the bar names nothing: the first of them may restart or stop what is selected.
  const waits = onlyHeld || (query.trim() === "" && !barActs);
  const found = entries.findIndex((entry) => entry.id === moved);
  const active = found === -1 ? (waits ? -1 : 0) : found;
  const idOf = (index: number): string => `${id}entry-${String(index)}`;

  // Once: before an entry runs, else when the panel goes, unless a press outside left the focus where it put it.
  const giveBack = useCallback(() => {
    if (!givesBack.current) {
      return;
    }
    givesBack.current = false;
    if (previous instanceof HTMLElement && previous !== document.body && previous.isConnected) {
      previous.focus();
    } else {
      field.current?.blur();
    }
    selectAgain(text);
  }, [previous, text]);
  useLayoutEffect(() => {
    givesBack.current = true;
    field.current?.focus();
    return giveBack;
  }, [giveBack]);

  // A press outside closes the panel and leaves the focus where the press put it.
  const pressed = useEffectEvent((event: MouseEvent) => {
    const target = event.target instanceof Element ? event.target : null;
    if (dialog.current?.contains(target) === true || (target?.closest(TRIGGER) ?? null) !== null) {
      return;
    }
    givesBack.current = false;
    onClose();
  });
  useEffect(() => {
    const listen = (event: MouseEvent): void => {
      pressed(event);
    };
    window.addEventListener("mousedown", listen, true);
    return () => {
      window.removeEventListener("mousedown", listen, true);
    };
  }, []);

  useEffect(() => {
    document.getElementById(`${id}entry-${String(active)}`)?.scrollIntoView?.({ block: "nearest" });
  }, [id, active]);

  function run(entry: PanelAction): void {
    giveBack();
    onClose();
    entry.run();
  }

  function move(by: number): void {
    const next = entries[Math.min(entries.length - 1, Math.max(0, active + by))];
    if (next !== undefined) {
      setMoved(next.id);
    }
  }

  return (
    <div
      ref={dialog}
      role="dialog"
      aria-label="Actions"
      className="actions-panel"
      // The keys go through the field, so a press anywhere in the panel leaves it the focus. A press in the field
      // itself places its caret.
      onMouseDown={(event) => {
        if (event.target !== field.current) {
          event.preventDefault();
        }
      }}
      onKeyDown={(event) => {
        switch (event.key) {
          case "ArrowDown":
            move(1);
            break;
          case "ArrowUp":
            move(-1);
            break;
          case "Enter": {
            const entry = entries[active];
            if (entry !== undefined && !event.repeat) {
              run(entry);
            }
            break;
          }
          case "Escape":
            onClose();
            break;
          // The field is the only control of the panel.
          case "Tab":
            break;
          default:
            return;
        }
        event.preventDefault();
      }}
    >
      <div role="listbox" aria-label="Actions" id={`${id}list`} className="actions-list">
        {groups.map((group) => (
          <div key={group.title} role="group" aria-label={group.title}>
            <p className="actions-section" aria-hidden="true">
              {group.title}
            </p>
            {group.entries.map(({ entry, letters, sub }) => {
              const at = entries.indexOf(entry);
              return (
                <div
                  key={entry.id}
                  id={idOf(at)}
                  role="option"
                  aria-selected={at === active}
                  className={entry.destructive === true ? "actions-entry destructive" : "actions-entry"}
                  onMouseMove={() => {
                    // A nudge of the mouse never gives Enter a held entry, a click runs it.
                    if (!onlyHeld) {
                      setMoved(entry.id);
                    }
                  }}
                  onClick={() => {
                    run(entry);
                  }}
                >
                  <span className="actions-label">{marked(entry.label, letters)}</span>
                  {sub === undefined ? null : <span className="actions-sub">{sub}</span>}
                  {entry.keys === undefined ? null : <kbd>{entry.keys}</kbd>}
                  {at === active ? (
                    <kbd className="actions-enter" aria-hidden="true">
                      ↵
                    </kbd>
                  ) : null}
                </div>
              );
            })}
          </div>
        ))}
      </div>
      {entries.length === 0 ? <p className="actions-none">{`No action matches "${query.trim()}"`}</p> : null}
      <div className="actions-search">
        <input
          ref={field}
          type="text"
          role="combobox"
          aria-label="Search for actions"
          aria-expanded="true"
          aria-controls={`${id}list`}
          aria-activedescendant={entries[active] === undefined ? undefined : idOf(active)}
          placeholder="Search for actions…"
          autoComplete="off"
          spellCheck={false}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
            setMoved(null);
          }}
        />
        <kbd aria-hidden="true">⌘K</kbd>
      </div>
    </div>
  );
}
