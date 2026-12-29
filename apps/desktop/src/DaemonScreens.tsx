import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";

import { APP_VERSION } from "./app-version";
import { BrandMark } from "./BrandMark";
import { CopyBox } from "./CopyBox";
import { failureMessage, failureTitle, type DaemonSnapshot, type DaemonStore } from "./daemon";
import { FactIcon } from "./FactIcon";
import { daemonVersionOf, useDoctor, type DoctorStore } from "./doctor";
import { ChecksWithoutDaemon } from "./DoctorScreen";
import { GlyphMark } from "./Glyph";
import { RetryButton, type Retry } from "./RetryButton";
import { Sheet, useReturnFocus } from "./Sheet";
import { formatMoment } from "./time";

/** The command that has a session manager keep the Daemon running, which the developer runs in a terminal. */
const INSTALL_UNIT = "procly unit install";

/** The command the restart sheet stands for, run by hand. */
const STOP_DAEMON = "procly daemon stop";

/** The command that updates the app to a release matching a newer Daemon, which the developer runs in a terminal. */
const UPDATE_APP = "brew upgrade --cask procly";

/** What a click starts: the call, whether it is running, and why the last one failed. */
function useAction(run: () => Promise<void>): { start: () => void; pending: boolean; error: string | null } {
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // A ref, since 2 presses may come before the disabled button is drawn.
  const running = useRef(false);
  const start = (): void => {
    if (running.current) {
      return;
    }
    running.current = true;
    setPending(true);
    setError(null);
    run()
      .catch((reason: unknown) => {
        setError(failureMessage(reason));
      })
      .finally(() => {
        running.current = false;
        setPending(false);
      });
  };
  return { start, pending, error };
}

/** The snapshots with nothing to show in a sidebar or a drawer, which take the whole window instead. */
export type BlockingSnapshot = Extract<
  DaemonSnapshot,
  { kind: "no-daemon" | "protocol-mismatch" | "failure" }
>;

/**
 * Whether the Daemon cannot be read, gave an error or an unexpected answer, or speaks another protocol, so that the
 * window shows a state screen.
 */
export function isBlocking(snapshot: DaemonSnapshot): snapshot is BlockingSnapshot {
  return (
    snapshot.kind === "no-daemon" || snapshot.kind === "protocol-mismatch" || snapshot.kind === "failure"
  );
}

/**
 * The screen of a Daemon that cannot be used, on the whole window and not in the 3-pane shell. `lastAnswer` is when a
 * Status last answered, `null` while none did.
 */
export function DaemonStateScreen({
  snapshot,
  store,
  doctor,
  lastAnswer,
  retry,
}: {
  snapshot: BlockingSnapshot;
  store: DaemonStore;
  doctor: DoctorStore;
  lastAnswer: number | null;
  retry: Retry;
}) {
  switch (snapshot.kind) {
    case "no-daemon":
      return <DaemonNotRunning store={store} doctor={doctor} />;
    case "protocol-mismatch":
      return <DaemonOfAnotherVersion daemon={snapshot.daemon} app={snapshot.app} store={store} />;
    case "failure":
      return (
        <DaemonGaveNoStatus
          message={snapshot.message}
          unanswered={snapshot.unanswered}
          retry={retry}
          doctor={doctor}
          lastAnswer={lastAnswer}
        />
      );
    default: {
      const unhandled: never = snapshot;
      throw new Error(`unhandled snapshot: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * A narrow column at the top: the brand mark, the title, then what the developer can do. `below` is a block wider
 * than the column. The overlay title bar leaves the top of the window to the traffic lights, so a strip there moves
 * the window, as the one of the sidebar does.
 */
function StateScreen({
  title,
  children,
  below = null,
}: {
  title: string;
  children: ReactNode;
  below?: ReactNode;
}) {
  return (
    <>
      <div className="state-drag" data-tauri-drag-region />
      <main className="state-screen">
        <div className="state-column">
          <BrandMark />
          <h2 className="title">{title}</h2>
          {children}
        </div>
        {below}
      </main>
    </>
  );
}

/** Why the Daemon failed, marked as a failure. */
function FailureLine({ message, role }: { message: string; role?: "alert" }) {
  return (
    <p className="state-error tone-fail" role={role}>
      <GlyphMark glyph="failure" />
      <span>{message}</span>
    </p>
  );
}

/**
 * The Daemon gave an error, an answer this app cannot read or no answer at all, for longer than a short outage or
 * since the window opened. The poller keeps asking, and the window recovers on the next Status. The screen has no bottom bar, and keeps
 * the release of the Daemon with the time of the last Status that answered.
 */
function DaemonGaveNoStatus({
  message,
  unanswered,
  retry,
  doctor,
  lastAnswer,
}: {
  message: string;
  unanswered: boolean;
  retry: Retry;
  doctor: DoctorStore;
  lastAnswer: number | null;
}) {
  const version = daemonVersionOf(useDoctor(doctor, null));
  const again = useRef<HTMLButtonElement>(null);
  // Try Again is the default of the screen: it takes the focus, and an Enter nothing else takes. It takes the focus
  // again once an answer came, since it was disabled meanwhile.
  useEffect(() => {
    if (!retry.waiting) {
      again.current?.focus();
    }
  }, [retry.waiting]);
  useEnterOnNothing(retry.ask);
  return (
    <StateScreen title={failureTitle(unanswered)}>
      <p className="muted">
        Its Services may still run, Procly cannot see them until it answers. This window keeps asking.
      </p>
      <FailureLine message={message} />
      {lastAnswer === null ? null : (
        <p className="caption">
          {`Daemon${version === null ? "" : ` ${version}`}, updated at ${formatMoment(lastAnswer, lastAnswer)}`}
        </p>
      )}
      <p>
        <RetryButton ref={again} retry={retry} />
      </p>
    </StateScreen>
  );
}

/**
 * Runs `act` on an Enter that no control takes, which is where the focus is once the developer clicked the screen
 * beside its buttons. A focused button answers Enter by itself. A held key and a key with a modifier do nothing.
 */
function useEnterOnNothing(act: () => void): void {
  useEffect(() => {
    const press = (event: KeyboardEvent): void => {
      const modified = event.metaKey || event.ctrlKey || event.altKey || event.shiftKey;
      if (event.key !== "Enter" || event.repeat || modified || event.target !== document.body) {
        return;
      }
      event.preventDefault();
      act();
    };
    window.addEventListener("keydown", press);
    return () => {
      window.removeEventListener("keydown", press);
    };
  });
}

/**
 * No Daemon answers. The app never starts one on its own: the developer does, with the button or Enter, and the window
 * recovers on the next answer of the poller. Under the button, the checks of the installation that run without a
 * Daemon, which doctor ran when the app entered this state.
 */
function DaemonNotRunning({ store, doctor }: { store: DaemonStore; doctor: DoctorStore }) {
  const start = useAction(() => store.startDaemon());
  const button = useRef<HTMLButtonElement>(null);
  // The button takes the focus when the screen opens, and again once a start ended, since it was disabled meanwhile. In
  // a layout effect, so that the screen never shows the end of a start before the button has the focus back.
  useLayoutEffect(() => {
    if (!start.pending) {
      button.current?.focus();
    }
  }, [start.pending]);
  useEnterOnNothing(start.start);
  const failed = start.error !== null && !start.pending;
  return (
    <StateScreen
      title={failed ? "The Daemon did not start" : "The Daemon is not running"}
      below={<ChecksWithoutDaemon store={doctor} />}
    >
      <p className="muted">
        Procly shows nothing until it runs. Starting it takes back the Services a previous Daemon left
        running. This window updates by itself once the Daemon runs, also when you start it from a terminal.
      </p>
      {start.error === null ? null : <FailureLine message={start.error} role="alert" />}
      <p>
        <button
          ref={button}
          type="button"
          className={start.pending ? "button brand" : "button brand enter-hint"}
          disabled={start.pending}
          aria-busy={start.pending || undefined}
          onClick={start.start}
        >
          {start.pending ? (
            <>
              <GlyphMark glyph="busy" />
              Starting…
            </>
          ) : (
            <>
              <FactIcon icon="play" />
              Start the Daemon
            </>
          )}
        </button>
      </p>
      <p className="caption">To start it with your session instead</p>
      <CopyBox text={INSTALL_UNIT} />
    </StateScreen>
  );
}

/**
 * Why the app reads nothing from the Daemon. The release of a Daemon that speaks another protocol is unknown, since it
 * refuses Status and doctor leaves `daemon_version` empty, so the 2 protocols are what is named beside the app's.
 */
function differentProtocols(daemon: number, app: number): string {
  return `It speaks protocol ${daemon}, this app is ${APP_VERSION} and speaks ${app}. They speak different protocol versions, so the app cannot read anything from it.`;
}

/**
 * The Daemon speaks another protocol version than this app. An older one can be restarted behind a confirmation, a
 * newer one cannot: the app never replaces a Daemon by an older one.
 */
function DaemonOfAnotherVersion({ daemon, app, store }: { daemon: number; app: number; store: DaemonStore }) {
  const [confirming, setConfirming] = useState(false);
  return (
    <StateScreen
      title={daemon < app ? "The Daemon runs an older version" : "The Daemon runs a newer version"}
    >
      {daemon < app ? (
        <>
          <p className="muted">{differentProtocols(daemon, app)}</p>
          <div className="state-warning">
            <p>
              <GlyphMark glyph="warning" />
              <b>Restarting it stops every Service and Job of every Repository.</b>
            </p>
            <p className="muted">
              {`Services come back once your agents or you run procly up again. Jobs do not come back. The new Daemon runs ${APP_VERSION}, the release this app ships.`}
            </p>
          </div>
          <p>
            <button
              type="button"
              className="button danger"
              onClick={() => {
                setConfirming(true);
              }}
            >
              <FactIcon icon="restart" />
              Restart the Daemon…
            </button>
          </p>
          <p className="caption">Or stop it yourself from a terminal</p>
          <CopyBox text={STOP_DAEMON} />
          <p className="caption">This window then offers Start the Daemon, on the new version.</p>
          {confirming ? (
            <RestartSheet
              store={store}
              onCancel={() => {
                setConfirming(false);
              }}
            />
          ) : null}
        </>
      ) : (
        <>
          <p className="muted">
            {`${differentProtocols(daemon, app)} Restarting the Daemon from here would replace it with an older one, so the app does not offer it.`}
          </p>
          <p className="caption">Update the app to match</p>
          <CopyBox text={UPDATE_APP} />
        </>
      )}
    </StateScreen>
  );
}

/** The sheet before a restart: what it does, what it costs, the command it stands for. Cancel is the default. */
function RestartSheet({ store, onCancel }: { store: DaemonStore; onCancel: () => void }) {
  const restart = useAction(() => store.restartDaemon());
  const cancel = useRef<HTMLButtonElement>(null);
  useReturnFocus();

  // The buttons come back after a restart that failed, and the focus goes to the one that does no harm.
  const failed = !restart.pending && restart.error !== null;
  useEffect(() => {
    if (failed) {
      cancel.current?.focus();
    }
  }, [failed]);

  return (
    <Sheet className="sheet" labelledBy="restart-title" busy={restart.pending} onEscape={onCancel}>
      <h2 id="restart-title" className="title">
        Restart the Daemon?
      </h2>
      <p>This stops the Daemon, then starts the one this app embeds.</p>
      <p className="loss">Every Service and Job stops, in every Worktree.</p>
      <p>Services come back once your agents or you run procly up again. Jobs do not come back.</p>
      <p className="caption">The same, from a terminal:</p>
      <CopyBox text={STOP_DAEMON} />
      {restart.error === null ? null : (
        <p role="alert" className="error">
          {restart.error}
        </p>
      )}
      {restart.pending ? <p className="caption">Restarting…</p> : null}
      <div className="actions">
        <button type="button" className="button danger" disabled={restart.pending} onClick={restart.start}>
          Restart the Daemon
        </button>
        {/* Cancel sits on the right and takes the focus, so that Enter never restarts by reflex. */}
        <button
          ref={cancel}
          type="button"
          className="button default"
          autoFocus
          disabled={restart.pending}
          onClick={onCancel}
        >
          Cancel
        </button>
      </div>
    </Sheet>
  );
}
