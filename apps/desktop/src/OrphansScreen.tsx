import { useContext, useEffect, useEffectEvent, useRef, useState } from "react";

import { CopyBox } from "./CopyBox";
import { failureMessage } from "./daemon";
import { useMaySend } from "./daemon-gate";
import { FactIcon } from "./FactIcon";
import { GlyphMark } from "./Glyph";
import {
  COLLECT_COMMAND,
  deleteOrphans,
  deletionLabel,
  describeOrphan,
  groupByWorktree,
  lossSentence,
  ORPHAN_ICONS,
  orphanKey,
  removedWorktreeLabel,
} from "./orphans";
import { reportOfScan, useOrphanScan, type OrphanScan, type OrphanScanStore } from "./orphan-scan";
import { PrimaryAction, PrimaryActionHidden } from "./PrimaryAction";
import type { GcReport } from "./protocol/GcReport";
import type { Orphan } from "./protocol/Orphan";
import { Sheet, useReturnFocus } from "./Sheet";
import { TitleBar } from "./TitleBar";

/** Where keys write text, and where Enter already does something of its own. */
const TYPED_IN = "input:not([type=checkbox]), textarea, select";
const PRESSED = "button, a[href]";

/**
 * The Orphans the Daemon found, grouped by the removed Worktree that left them, each naming the data its deletion
 * drops and holding a checkbox. The screen shows the `orphans` of the last dry run, which it asks for when it opens, and
 * the sheet deletes the checked ones and nothing else.
 */
export function OrphansScreen({ store }: { store: OrphanScanStore }) {
  const scan = useOrphanScan(store);
  // The Orphans checked when the sheet opened, and how many were left, null while there is no sheet: a rescan does not
  // change what it deletes.
  const [sheet, setSheet] = useState<{ shown: Orphan[]; kept: number } | null>(null);
  // What the developer checked or unchecked, by `orphanKey`, so that a rescan keeps it.
  const [choices, setChoices] = useState<ReadonlyMap<string, boolean>>(new Map());
  const deleteButton = useRef<HTMLButtonElement>(null);
  const maySend = useMaySend();
  // Whether the actions wait for the Daemon, which Enter then does not ask to look again.
  const held = useContext(PrimaryActionHidden);

  useEffect(() => {
    void store.run();
  }, [store]);

  const report = reportOfScan(scan);
  const isChecked = (orphan: Orphan): boolean =>
    choices.get(orphanKey(orphan)) ?? !describeOrphan(orphan).loss;
  const orphans = report?.orphans ?? [];
  const checked = orphans.filter(isChecked);

  function openSheet(): void {
    // A sheet whose Delete would send nothing is not opened.
    if (checked.length > 0 && maySend()) {
      setSheet({ shown: checked, kept: orphans.length - checked.length });
    }
  }

  // Enter looks again and never deletes, on the button that opens the sheet included: the deletion goes through a click,
  // Space or ⌘⌫. Every other control keeps its own Enter.
  const looksAt = (focused: Element): boolean =>
    focused === deleteButton.current || focused.closest(`${TYPED_IN}, ${PRESSED}`) === null;
  const onKey = useEffectEvent((event: KeyboardEvent) => {
    const target = event.target instanceof Element ? event.target : null;
    const onDelete = target !== null && target === deleteButton.current;
    if (onDelete && event.key === "Enter") {
      event.preventDefault();
    }
    // A sheet, this one or one of the window, takes the keys.
    if (event.repeat || document.querySelector('[role="dialog"]') !== null) {
      return;
    }
    if (event.key === "Enter") {
      const modified = event.metaKey || event.ctrlKey || event.shiftKey || event.altKey;
      if (!modified && !held && (target === null || looksAt(target))) {
        event.preventDefault();
        void store.run();
      }
    } else if (event.key === "Backspace" && (event.metaKey || event.ctrlKey)) {
      if ((target?.closest(TYPED_IN) ?? null) === null) {
        event.preventDefault();
        openSheet();
      }
    }
  });
  useEffect(() => {
    const listen = (event: KeyboardEvent): void => {
      onKey(event);
    };
    window.addEventListener("keydown", listen);
    return () => {
      window.removeEventListener("keydown", listen);
    };
  }, []);

  function closeSheet(): void {
    setSheet(null);
    void store.run();
  }

  /** Once a deletion is over, what it sent goes back to its default: data still there is never left checked. */
  function forget(sent: Orphan[]): void {
    setChoices((previous) => {
      const next = new Map(previous);
      for (const orphan of sent) {
        next.delete(orphanKey(orphan));
      }
      return next;
    });
    closeSheet();
  }

  return (
    <section aria-label="Orphans">
      {/* The listener above answers Enter, so the bar only names it and runs the same scan on a click. */}
      <PrimaryAction
        label="Look Again"
        listens={false}
        runsAt={looksAt}
        run={() => {
          void store.run();
        }}
      />
      <TitleBar
        className="orphans-bar"
        title="Orphans"
        under="What removed Worktrees left behind, in every Repository."
        actions={
          orphans.length === 0 ? undefined : (
            <button
              ref={deleteButton}
              type="button"
              className="button danger delete-orphans"
              disabled={checked.length === 0}
              aria-keyshortcuts="Meta+Backspace"
              onClick={openSheet}
            >
              {`${deletionLabel(checked)}…`}
              <kbd aria-hidden="true">⌘⌫</kbd>
            </button>
          )
        }
      >
        {scan.kind === "running" && report !== null ? (
          <p className="caption">Looking for Orphans…</p>
        ) : undefined}
      </TitleBar>
      {orphans.length === 0 ? null : (
        <p className="orphan-selection">
          <span>
            <strong>{`${checked.length} of ${orphansCount(orphans.length)}`}</strong> checked. The ones that
            lose data start unchecked.
          </span>
          <button
            type="button"
            className="button"
            onClick={() => {
              const all = checked.length !== orphans.length;
              setChoices(new Map(orphans.map((orphan) => [orphanKey(orphan), all])));
            }}
          >
            {checked.length === orphans.length ? "Uncheck all" : "Check all"}
          </button>
        </p>
      )}
      <ScanView
        scan={scan}
        isChecked={isChecked}
        onCheck={(orphan, checked) => {
          setChoices((previous) => new Map(previous).set(orphanKey(orphan), checked));
        }}
        onLook={() => {
          void store.run();
        }}
      />
      {sheet === null ? null : (
        <CollectSheet
          shown={sheet.shown}
          kept={sheet.kept}
          onClose={closeSheet}
          onDone={() => {
            forget(sheet.shown);
          }}
        />
      )}
    </section>
  );
}

function ScanView({
  scan,
  isChecked,
  onCheck,
  onLook,
}: {
  scan: OrphanScan;
  isChecked: (orphan: Orphan) => boolean;
  onCheck: (orphan: Orphan, checked: boolean) => void;
  onLook: () => void;
}) {
  if (scan.kind === "failure") {
    return (
      <>
        <p role="alert" className="error">
          {scan.message}
        </p>
        <button type="button" className="button" onClick={onLook}>
          Look again
        </button>
      </>
    );
  }
  const report = reportOfScan(scan);
  if (report === null) {
    return <Looking />;
  }
  const { orphans, skipped, warnings } = report;
  return (
    <>
      {orphans.length === 0 ? <NoOrphan /> : null}
      {groupByWorktree(orphans).map((group) => {
        const label = removedWorktreeLabel(group.worktree);
        return (
          <section key={`${group.repository}\n${group.worktree}`} aria-label={label} className="group">
            <div className="orphan-head">
              <h3 className="subtitle">{label}</h3>
              <span className="mark">Removed</span>
              <span className="caption">{orphansCount(group.orphans.length)}</span>
            </div>
            <p className="caption mono">{group.worktree}</p>
            <ul className="list">
              {group.orphans.map((orphan) => (
                <OrphanRow
                  key={orphanKey(orphan)}
                  orphan={orphan}
                  checked={isChecked(orphan)}
                  onCheck={(checked) => {
                    onCheck(orphan, checked);
                  }}
                />
              ))}
            </ul>
          </section>
        );
      })}
      {skipped.map((repository) => (
        <p key={repository.repository} className="caption">
          {`${repository.repository}: cannot list its Worktrees, nothing of it is an Orphan (${repository.error})`}
        </p>
      ))}
      {warnings.map((warning) => (
        <p key={warning} className="caption">
          {warning}
        </p>
      ))}
      {orphans.length === 0 ? null : (
        <p className="foot-note">
          Procly finds an Orphan when Git no longer lists its Worktree and no Pinned branch holds it. Nothing
          is deleted until you confirm.
        </p>
      )}
    </>
  );
}

/** The widths of the placeholder rows of the first look, in percent. */
const SKELETON = [62, 48, 55];

/** Holds the place of the list while the first look runs. The rows are hidden from a screen reader, the line says it. */
function Looking() {
  return (
    <div className="orphan-card">
      <p className="caption">Looking for Orphans…</p>
      <div aria-hidden="true">
        {SKELETON.map((width) => (
          <div key={width} className="orphan-skeleton">
            <span className="skel" style={{ width: `${width}%` }} />
            <span className="skel" style={{ width: `${width - 20}%` }} />
          </div>
        ))}
      </div>
    </div>
  );
}

function NoOrphan() {
  return (
    <div className="worktree-empty no-orphan">
      <GlyphMark glyph="passed" />
      <h3 className="title">No Orphan.</h3>
      <p className="muted">
        Every Lease, database, volume and Isolated container belongs to a Worktree Git still lists, or is held
        by a Pinned branch.
      </p>
    </div>
  );
}

/** One Orphan and its checkbox. The label holds the whole row, so a click anywhere on it checks. */
function OrphanRow({
  orphan,
  checked,
  onCheck,
}: {
  orphan: Orphan;
  checked: boolean;
  onCheck: (checked: boolean) => void;
}) {
  const line = describeOrphan(orphan);
  return (
    <li className="item item-orphan">
      <label>
        <input
          type="checkbox"
          aria-label={line.loss ? `Delete ${line.what}, its data is lost` : `Delete ${line.what}`}
          checked={checked}
          onChange={(event) => {
            onCheck(event.target.checked);
          }}
        />
        <FactIcon icon={ORPHAN_ICONS[orphan.kind]} />
        <span className="item-name">{line.what}</span>
        <span className={line.loss ? "orphan-effect loss" : "orphan-effect muted"}>
          {line.drops}
          {checked ? null : <span className="orphan-kept">Kept</span>}
        </span>
      </label>
    </li>
  );
}

function orphansCount(count: number): string {
  return count === 1 ? "1 Orphan" : `${count} Orphans`;
}

/**
 * The sheet before a collection, then its result: what it deletes, what it loses first, the command it stands for.
 * Its body scrolls, so that a long list of lost data never pushes its buttons out of the window.
 */
function CollectSheet({
  shown,
  kept,
  onClose,
  onDone,
}: {
  shown: Orphan[];
  /** How many Orphans of the screen were left unchecked. */
  kept: number;
  onClose: () => void;
  onDone: () => void;
}) {
  const [state, setState] = useState<
    { kind: "confirm"; error: string | null } | { kind: "deleting" } | { kind: "result"; report: GcReport }
  >({ kind: "confirm", error: null });
  const cancel = useRef<HTMLButtonElement>(null);
  const maySend = useMaySend();
  useReturnFocus();

  // The buttons come back after a deletion that failed, and the focus goes to the one that does no harm.
  const failed = state.kind === "confirm" && state.error !== null;
  useEffect(() => {
    if (failed) {
      cancel.current?.focus();
    }
  }, [failed]);

  function collect(): void {
    if (!maySend()) {
      return;
    }
    setState({ kind: "deleting" });
    // The Orphans are sent back as the dry run returned them, never a bare apply.
    deleteOrphans(shown).then(
      (report) => {
        setState({ kind: "result", report });
      },
      (reason: unknown) => {
        setState({ kind: "confirm", error: failureMessage(reason) });
      },
    );
  }

  if (state.kind === "result") {
    return <ResultSheet report={state.report} kept={kept} onDone={onDone} />;
  }
  const pending = state.kind === "deleting";
  const loss = lossSentence(shown);
  return (
    <Sheet
      overlay="overlay overlay-centered"
      className="sheet sheet-release"
      labelledBy="collect-title"
      busy={pending}
      onEscape={onClose}
    >
      <div className="sheet-body">
        <h2 id="collect-title" className="title">
          {`Delete ${orphansCount(shown.length)}?`}
        </h2>
        {loss === null ? null : (
          <p role="alert" className="callout">
            <GlyphMark glyph="failure" />
            <span>{loss}</span>
          </p>
        )}
        <p>Each one is deleted from the Daemon and from disk:</p>
        <ul aria-label="What it deletes" className="list">
          {shown.map((orphan) => {
            const line = describeOrphan(orphan);
            return (
              <li
                key={orphanKey(orphan)}
                className={line.loss ? "item collect-line loss" : "item collect-line"}
              >
                <FactIcon icon={ORPHAN_ICONS[orphan.kind]} />
                <span>
                  <span className="item-name">{line.what}</span>
                  <span className="muted">{` from ${removedWorktreeLabel(orphan.worktree)}`}</span>
                </span>
                <span className={line.loss ? "collect-drops" : "collect-drops muted"}>{line.drops}</span>
              </li>
            );
          })}
        </ul>
        <p className={loss === null ? undefined : "loss"}>This cannot be undone.</p>
        <p className="caption">From a terminal, which deletes every Orphan it finds, not only these:</p>
        <CopyBox text={COLLECT_COMMAND} />
      </div>
      {state.kind === "confirm" && state.error !== null ? (
        <p role="alert" className="error sheet-error">
          {state.error}
        </p>
      ) : null}
      <div className="actions">
        <button
          type="button"
          className="button danger"
          disabled={pending}
          aria-busy={pending || undefined}
          onClick={collect}
        >
          {pending ? <GlyphMark glyph="busy" /> : null}
          {pending ? "Deleting…" : deletionLabel(shown)}
        </button>
        {/* Cancel sits on the right and takes the focus, so that Enter never deletes by reflex. */}
        <button
          ref={cancel}
          type="button"
          className="button default"
          autoFocus
          disabled={pending}
          onClick={onClose}
        >
          Cancel
        </button>
      </div>
    </Sheet>
  );
}

/** What the collection did, item by item: the Orphans not deleted come with their reason. */
function ResultSheet({ report, kept, onDone }: { report: GcReport; kept: number; onDone: () => void }) {
  const deleted = report.orphans.filter((orphan) => orphan.deleted).length;
  return (
    <Sheet
      overlay="overlay overlay-centered"
      className="sheet sheet-release"
      labelledBy="result-title"
      onEscape={onDone}
    >
      <div className="sheet-body">
        <h2 id="result-title" className="title">
          {`Deleted ${orphansCount(deleted)}`}
        </h2>
        <ul className="list">
          {report.orphans.map((orphan) => (
            <li key={orphanKey(orphan)} className="item item-block">
              <span className="item-name">{describeOrphan(orphan).what}</span>
              <span className="caption">{removedWorktreeLabel(orphan.worktree)}</span>
              {orphan.deleted ? (
                <span className="muted">Deleted</span>
              ) : (
                <span className="error">{`Not deleted: ${orphan.error ?? "the Daemon gave no reason"}`}</span>
              )}
            </li>
          ))}
        </ul>
        {report.warnings.map((warning) => (
          <p key={warning} className="caption">
            {warning}
          </p>
        ))}
        {kept === 0 ? null : <p className="caption">{`${orphansCount(kept)} kept, unchecked`}</p>}
      </div>
      <div className="actions">
        <button type="button" className="button default" autoFocus onClick={onDone}>
          Done
        </button>
      </div>
    </Sheet>
  );
}
