import { useState, type ReactNode } from "react";

import { CopyBox } from "./CopyBox";
import type { FailureKey } from "./daemon";
import { DrawerContent, type DrawerControl } from "./Drawer";
import {
  composeStatement,
  foreignStatement,
  jobStatement,
  serviceStatement,
  type Statement,
} from "./inspect";
import { basename, worktreeLabel, worktreeNames } from "./labels";
import { logsCommand, stopCommand } from "./menu";
import { isSeen, useFailed } from "./needs-you";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { useOutput, type OutputTarget } from "./output";
import { OutputFind, OutputLines, OutputTools, useOutputReading } from "./OutputReader";
import { PortPill, PortPills } from "./PortPill";
import { PrimaryAction, type ActionTarget } from "./PrimaryAction";
import type { Followed, Selected } from "./selection";
import { ServiceActions } from "./ServiceActions";
import { failureOf, openLocalhost } from "./settings";
import { inWorktree } from "./shell";
import { runs, type StateWord } from "./state";
import { State, StateGlyph } from "./StateMark";
import { formatMoment } from "./time";
import { useCopy } from "./Toast";

/** What to follow or read for the selection. A Service or a Job is followed, a Compose service is read once. */
function targetOf(selected: Followed): OutputTarget {
  switch (selected.kind) {
    case "service":
      return {
        mode: "follow",
        name: selected.service.service,
        cwd: selected.worktree.path,
        running: runs(selected.service),
      };
    case "job":
      return {
        mode: "follow",
        name: selected.job.id,
        cwd: selected.job.cwd,
        running: selected.job.state === "running",
      };
    case "compose":
      return { mode: "snapshot", name: selected.container.service, cwd: selected.worktree.path };
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * The key of the failure the selection may be, nothing for a Compose service, which is listed because it runs, nor for
 * a Foreign process, which is not an ended failure.
 */
export function failureKeyOf(selected: Selected): FailureKey | null {
  switch (selected.kind) {
    case "service":
      return {
        kind: "service",
        worktree: selected.worktree.path,
        service: selected.service.service,
        started_at: selected.service.started_at,
      };
    case "job":
      return { kind: "job", id: selected.job.id };
    case "compose":
    case "foreign":
      return null;
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

function statementOf(selected: Followed, failed: boolean): Statement {
  switch (selected.kind) {
    case "service":
      return serviceStatement(selected.service, failed);
    case "job":
      return jobStatement(selected.job, failed);
    case "compose":
      return composeStatement(selected.container);
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** The name of what is selected, and what it is with where it runs. */
interface Naming {
  name: string;
  /** Whether the name is a command line, which is drawn in the monospace face. */
  mono: boolean;
  where: string;
}

function namingOf(selected: Followed): Naming {
  switch (selected.kind) {
    case "service":
      return {
        name: selected.service.service,
        mono: false,
        where: `Process service in ${selected.repository}`,
      };
    case "job":
      return {
        name: selected.job.command,
        mono: true,
        where:
          selected.worktree === null
            ? "Job outside Repositories"
            : `Job in ${worktreeLabel(selected.worktree)}`,
      };
    case "compose":
      return {
        name: selected.container.service,
        mono: false,
        where: `Isolated Compose service in ${worktreeLabel(selected.worktree)}`,
      };
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** Where the selection runs, as the bottom bar names it: the folder of its Worktree, else the directory of the Job. */
function placeOf(selected: Followed): string {
  // Only a Job runs outside any Repository.
  if (selected.kind === "job") {
    return selected.worktree === null ? selected.job.cwd : basename(selected.worktree.path);
  }
  return basename(selected.worktree.path);
}

/** Whose output the bar of the drawer holds: the glyph of its state, its name, and its Worktree when it has one. */
function Label({
  state,
  name,
  worktree,
}: {
  state: StateWord;
  name: string;
  worktree: WorktreeStatus | null;
}) {
  return (
    <>
      <StateGlyph {...state} />
      <span className="drawer-name mono" title={name}>
        {name}
      </span>
      {worktree === null ? null : (
        <span className="drawer-where" title={worktreeLabel(worktree)}>
          {worktreeLabel(worktree)}
        </span>
      )}
    </>
  );
}

/**
 * The header of the drawer: the state of the item, its name and where it runs, then `children`, which explain it, its
 * `facts` on a line of their own, and at the end of the first lines its `actions`.
 */
function Header({
  state,
  naming,
  facts,
  actions,
  children,
}: {
  state: StateWord;
  naming: Naming;
  facts: ReactNode;
  actions: ReactNode;
  children: ReactNode;
}) {
  return (
    <section aria-label="Selection" className="drawer-head">
      <div className="drawer-about">
        <header className="drawer-title">
          <State {...state} />
          <h2 className={naming.mono ? "title mono" : "title"} title={naming.name}>
            {naming.name}
          </h2>
          <p className="caption" title={naming.where}>
            {naming.where}
          </p>
        </header>
        {children}
      </div>
      <dl className="facts">{facts}</dl>
      <div className="drawer-actions">{actions}</div>
    </section>
  );
}

/**
 * The drawer on the selection: in its header, what the item is in words, what to do next, its facts and its actions,
 * then its output. `at` is when the answer was read, `onChanged` asks for a fresh answer after an action.
 */
export function SelectedPanel({
  drawer,
  selected,
  at,
  seen,
  onMarkSeen,
  onChanged,
}: {
  drawer: DrawerControl;
  selected: Selected;
  at: number;
  /** The failures the developer marked as Seen, which offer no mark any more. */
  seen: FailureKey[];
  onMarkSeen: (key: FailureKey) => void;
  onChanged: () => void;
}) {
  // A Foreign process has no output to follow and no action, and the follow is a hook, so it has a panel of its own.
  if (selected.kind === "foreign") {
    return <ForeignPanel drawer={drawer} worktree={selected.worktree} process={selected.process} />;
  }
  return (
    <FollowedPanel
      drawer={drawer}
      selected={selected}
      at={at}
      seen={seen}
      onMarkSeen={onMarkSeen}
      onChanged={onChanged}
    />
  );
}

/**
 * The drawer on a Service, a Job or a Compose service, whose output it follows. The follow goes on while the drawer is
 * collapsed, so that the output is there when it opens.
 */
function FollowedPanel({
  drawer,
  selected,
  at,
  seen,
  onMarkSeen,
  onChanged,
}: {
  drawer: DrawerControl;
  selected: Followed;
  at: number;
  seen: FailureKey[];
  onMarkSeen: (key: FailureKey) => void;
  onChanged: () => void;
}) {
  const key = failureKeyOf(selected);
  const failed = useFailed(key);
  const statement = statementOf(selected, failed);
  const output = useOutput(targetOf(selected));
  const reading = useOutputReading(output.lines, drawer.show);
  const naming = namingOf(selected);
  const logs = logsCommand(selected);
  const markSeen =
    key !== null && failed && !isSeen(seen, key) ? (
      <button
        type="button"
        className="button"
        onClick={() => {
          onMarkSeen(key);
        }}
      >
        Mark as Seen
      </button>
    ) : null;
  return (
    <DrawerContent
      drawer={drawer}
      label={<Label state={statement.state} name={naming.name} worktree={selected.worktree} />}
      tools={
        <OutputTools
          output={output}
          reading={reading}
          snapshot={selected.kind === "compose"}
          onCopyLogs={() => {
            if (logs !== null) {
              void navigator.clipboard.writeText(logs);
            }
          }}
        />
      }
    >
      {/* A failure of a Job has no other action than the mark, which is what Enter does on it. */}
      {selected.kind === "job" && markSeen !== null && key !== null ? (
        <PrimaryAction
          label="Mark as Seen"
          target={{ name: naming.name, where: placeOf(selected) }}
          run={() => {
            onMarkSeen(key);
          }}
        />
      ) : null}
      <Header
        state={statement.state}
        naming={naming}
        facts={<Facts selected={selected} at={at} />}
        actions={
          <Actions selected={selected} failed={failed} onChanged={onChanged} onRefused={drawer.show}>
            {markSeen}
          </Actions>
        }
      >
        <p>{statement.summary}</p>
        <p>
          <span className="caption">Next</span> {statement.next}
        </p>
      </Header>
      {output.status === "failed" ? (
        <div className="output-failure">
          <p role="alert" className="error">
            {output.message}
          </p>
          {selected.kind === "compose" ? (
            <CopyBox text={inWorktree(selected.worktree.path, ["logs", selected.container.service])} />
          ) : null}
        </div>
      ) : null}
      <OutputFind reading={reading} />
      <OutputLines reading={reading} open={drawer.open} />
    </DrawerContent>
  );
}

/**
 * The actions of the selection, after `children`: Open localhost for a Service that listens, Stop and Restart. A Job has
 * none of them and gives the command that waits for it. A Service a Group covers has no row of its own, so the Group's
 * row, selected, holds the actions that reach what runs. `onRefused` is told that one of them failed.
 */
function Actions({
  selected,
  failed,
  onChanged,
  onRefused,
  children,
}: {
  selected: Followed;
  /** Whether the item ended in a failure. */
  failed: boolean;
  onChanged: () => void;
  onRefused: () => void;
  children: ReactNode;
}) {
  const copy = useCopy();
  switch (selected.kind) {
    case "service": {
      const { service } = selected;
      // Enter opens a healthy Service that listens. What it does on another one is the Restart or the command of
      // ServiceActions, when it names any.
      const opens = service.state === "healthy" && service.port !== null;
      return (
        <ServiceActions
          name={service.service}
          cwd={selected.worktree.path}
          running={runs(service)}
          restartable={service.restartable}
          neverStarted={service.state === "stopped"}
          onChanged={onChanged}
          onRefused={onRefused}
          failed={failed}
        >
          {children}
          {service.port !== null && runs(service) ? (
            <OpenLocalhost
              port={service.port}
              url={leaseUrl(service, service.port)}
              primaryOf={opens ? { name: service.service, where: placeOf(selected) } : null}
              onRefused={onRefused}
            />
          ) : null}
        </ServiceActions>
      );
    }
    case "compose": {
      const { service, port } = selected.container;
      // The status lists the containers that run, and does not tell whether the Daemon holds their environment.
      return (
        <ServiceActions
          name={service}
          cwd={selected.worktree.path}
          running
          restartable={false}
          onChanged={onChanged}
          onRefused={onRefused}
        >
          {children}
          {port === null ? null : (
            <PrimaryAction
              label={`Copy port ${String(port)}`}
              target={{ name: service, where: placeOf(selected) }}
              run={() => {
                copy(String(port), `Copied port ${String(port)}`);
              }}
            />
          )}
        </ServiceActions>
      );
    }
    case "job":
      return (
        <div className="controls">
          <div className="controls-buttons">{children}</div>
          <p className="caption">Wait for it from a terminal</p>
          <CopyBox text={`procly wait ${selected.job.id}`} />
        </div>
      );
    default: {
      const unhandled: never = selected;
      throw new Error(`unhandled selection: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** One fact of the header, its label then its value, which stay together when the facts wrap. */
function Fact({
  name,
  className,
  title,
  children,
}: {
  name: string;
  className?: string | undefined;
  title?: string;
  children: ReactNode;
}) {
  return (
    <div className="fact">
      <dt>{name}</dt>
      <dd className={className} title={title}>
        {children}
      </dd>
    </div>
  );
}

/**
 * The drawer on a Foreign process: what it is, the port and the pid, and the command to stop it, which the developer
 * runs. Procly never stops a process it did not start, so there is no Stop. A container has no pid, so it has no
 * command.
 */
function ForeignPanel({
  drawer,
  worktree,
  process,
}: {
  drawer: DrawerControl;
  worktree: WorktreeStatus;
  process: ForeignProcess;
}) {
  const statement = foreignStatement();
  const stop = stopCommand(process);
  const name = process.kind === "process" ? process.command : process.name;
  const copy = useCopy();
  return (
    <DrawerContent drawer={drawer} label={<Label state={statement.state} name={name} worktree={worktree} />}>
      {stop === null ? null : (
        <PrimaryAction
          label={`Copy ${stop}`}
          target={{ name, where: basename(worktree.path) }}
          run={() => {
            copy(stop, `Copied ${stop}`);
          }}
        />
      )}
      <Header
        state={statement.state}
        naming={{ name, mono: true, where: `Foreign ${process.kind} in ${worktreeLabel(worktree)}` }}
        facts={
          <>
            {process.ports.length === 0 ? null : (
              <Fact name="Port">
                <PortPills ports={process.ports} />
              </Fact>
            )}
            {process.kind === "process" ? (
              <Fact
                name="Process"
                className="facts-line"
                title={`${process.command}, pid ${String(process.pid)}`}
              >
                <code className="mono">{process.command}</code>
                {`, pid ${String(process.pid)}`}
              </Fact>
            ) : (
              <Fact name="Compose">
                {"project "}
                <code className="mono">{process.project}</code>
                {", service "}
                <code className="mono">{process.service}</code>
              </Fact>
            )}
          </>
        }
        actions={
          stop === null ? null : (
            <div className="controls">
              <p className="caption">Stop it yourself</p>
              <CopyBox text={stop} />
            </div>
          )
        }
      >
        <p className="muted">{statement.summary}</p>
      </Header>
      <p className="hint">Procly has no output for a process it did not start.</p>
    </DrawerContent>
  );
}

/**
 * The address of the Lease on `port` of `service`: the URL `Status` gives it when a browser opens its scheme, such as
 * `https://localhost:<port>` for a Port named `https`, else `http://localhost:<port>`, for a port of no known scheme,
 * for a scheme a browser does not open such as `smtp` or `postgresql`, and for a Daemon older than the `urls` of
 * `Status`.
 */
function leaseUrl(service: ServiceStatus, port: number): string {
  const address = `localhost:${String(port)}`;
  const urls = Object.values(service.urls ?? {});
  return (
    urls.find((url) => url === `https://${address}` || url === `http://${address}`) ?? `http://${address}`
  );
}

/**
 * Opens the Lease of a Service in the browser at `url`. A failure of Rust to open it stays under the buttons, and
 * `onRefused` is told. `primaryOf` is the Service when this is what Enter does on it, which the bottom bar then says.
 */
function OpenLocalhost({
  port,
  url,
  primaryOf,
  onRefused,
}: {
  port: number;
  url: string;
  primaryOf: ActionTarget | null;
  onRefused: () => void;
}) {
  const [error, setError] = useState<string | null>(null);
  const label = `Open localhost:${String(port)}`;
  const open = (): void => {
    setError(null);
    openLocalhost(url).catch((reason: unknown) => {
      setError(failureOf(reason).message);
      onRefused();
    });
  };
  return (
    <>
      <button type="button" className="button" onClick={open}>
        {label}
      </button>
      {primaryOf === null ? null : <PrimaryAction label={label} target={primaryOf} run={open} />}
      {error === null ? null : (
        <p role="alert" className="error">
          {error}
        </p>
      )}
    </>
  );
}

function Facts({ selected, at }: { selected: Followed; at: number }) {
  return (
    <>
      {selected.worktree === null ? null : (
        <>
          <Fact name="Worktree">{worktreeLabel(selected.worktree)}</Fact>
          {worktreeNames(selected.worktree).map(([name, value]) => (
            <Fact key={name} name={name} className={name === "Branch" ? undefined : "mono"}>
              {value}
            </Fact>
          ))}
        </>
      )}
      {selected.kind === "service" ? (
        <>
          {selected.service.port === null ? null : (
            <Fact name="Port">
              <PortPill port={selected.service.port} />
            </Fact>
          )}
          {/* A Service that never ran has no start to tell. */}
          {selected.service.state === "stopped" ? null : (
            <Fact name="Started">{formatMoment(selected.service.started_at, at)}</Fact>
          )}
        </>
      ) : null}
      {selected.kind === "compose" && selected.container.port !== null ? (
        <Fact name="Port">
          <PortPill port={selected.container.port} />
        </Fact>
      ) : null}
      {selected.kind === "job" ? (
        <>
          <Fact name="Job" className="mono">
            {selected.job.id}
          </Fact>
          <Fact name="Directory" className="mono">
            {selected.job.cwd}
          </Fact>
        </>
      ) : null}
    </>
  );
}
