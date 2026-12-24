import { useState, type ReactNode } from "react";

import { CopyBox } from "./CopyBox";
import { failureMessage } from "./daemon";
import { useTauriEvent } from "./doctor";
import { basename } from "./labels";
import { MENU_CHOICE } from "./menu";
import { PrimaryAction } from "./PrimaryAction";
import type { MenuChoice } from "./protocol/MenuChoice";
import { commandIn, restartService, stopService } from "./services";
import { useCopy } from "./Toast";

/**
 * Runs the actions of one item on the Daemon: whether one is under way, why the last one failed, and `run`. Every action
 * ends in `onChanged`, since the Daemon may have changed whatever the answer says, and `onRefused` hears of a failure.
 */
export function useServiceAction(onChanged: () => void, onRefused: () => void = () => undefined) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = (action: Promise<void>): void => {
    setBusy(true);
    setError(null);
    action
      .catch((reason: unknown) => {
        setError(failureMessage(reason));
        onRefused();
      })
      .finally(() => {
        setBusy(false);
        onChanged();
      });
  };
  return { busy, error, run };
}

/**
 * Stop and Restart of one Service, or a command to copy when the app cannot restart it. A failure stays under the
 * buttons, and every action ends in a refresh, since the Daemon may have changed whatever the answer says. `children`
 * are the other buttons of the item, drawn before these.
 *
 * The bottom bar names Restart only for a failure, so that Enter never restarts what runs or what ended on its own. For
 * a failure the app cannot restart, and for a Service that never started, it names the copy of the command.
 */
export function ServiceActions({
  name,
  cwd,
  running,
  restartable,
  neverStarted = false,
  failed = false,
  onChanged,
  onRefused,
  children,
}: {
  name: string;
  cwd: string;
  /** Whether there is something to stop. */
  running: boolean;
  /** Whether the Daemon holds the environment a Restart replays, `false` when the status does not tell. */
  restartable: boolean;
  /** Whether the Service is declared and has no row of its own, so that the command to copy starts it with `up`. */
  neverStarted?: boolean;
  /** Whether it ended in a failure, as Rust said it. */
  failed?: boolean;
  onChanged: () => void;
  /** Told when an action failed, so that what holds these buttons shows why: the menu bar acts while it is hidden. */
  onRefused: () => void;
  children?: ReactNode;
}) {
  const { busy, error, run } = useServiceAction(onChanged, onRefused);
  const copy = useCopy();
  const command = commandIn(cwd, `${neverStarted ? "up" : "restart"} ${name}`);
  const target = { name, where: basename(cwd) };
  const restart = (): void => {
    run(restartService(name, cwd));
  };

  // Restart and Stop of the menu bar act on the selection, which is this Service, as these buttons do.
  useTauriEvent<MenuChoice>(MENU_CHOICE, (choice) => {
    if (busy) {
      return;
    }
    if (choice === "restart" && restartable) {
      restart();
    } else if (choice === "stop" && running) {
      run(stopService(name, cwd));
    }
  });

  return (
    <div className="controls">
      <div className="controls-buttons">
        {children}
        {running ? (
          <button
            type="button"
            className="button"
            aria-label={`Stop ${name}`}
            disabled={busy}
            onClick={() => {
              run(stopService(name, cwd));
            }}
          >
            Stop
          </button>
        ) : null}
        {restartable ? (
          <button
            type="button"
            className="button"
            aria-label={`Restart ${name}`}
            disabled={busy}
            onClick={restart}
          >
            Restart
          </button>
        ) : null}
      </div>
      {restartable ? null : <CopyBox text={command} />}
      {error === null ? null : (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      {failed && restartable ? (
        <PrimaryAction label="Restart" target={target} disabled={busy} run={restart} />
      ) : null}
      {(failed || neverStarted) && !restartable ? (
        <PrimaryAction
          label={neverStarted ? "Copy Up Command" : "Copy Restart Command"}
          target={target}
          run={() => {
            copy(command, neverStarted ? "Copied the up command" : "Copied the restart command");
          }}
        />
      ) : null}
    </div>
  );
}
