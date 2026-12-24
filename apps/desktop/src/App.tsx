import { listen } from "@tauri-apps/api/event";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type ReactNode,
} from "react";

import { BrandMark } from "./BrandMark";
import { rowMenu, useContextMenu, worktreeMenu } from "./context-menu";
import { CopyBox } from "./CopyBox";
import { DaemonStateScreen, isBlocking, type BlockingSnapshot } from "./DaemonScreens";
import {
  failureMessage,
  type DaemonSnapshot,
  type DaemonStore,
  type FailureKey,
  type NeedsYou,
} from "./daemon";
import {
  createDoctorStore,
  REFRESH_REQUESTED,
  useDoctor,
  useTauriEvent,
  type DoctorState,
  type DoctorStore,
} from "./doctor";
import { DoctorScreen, ReleaseBanner } from "./DoctorScreen";
import { Drawer, DrawerContent, useDrawer } from "./Drawer";
import { GlyphMark } from "./Glyph";
import { ItemRow } from "./ItemRow";
import { basename, repositoryLabel, worktreeLabel, worktreeTooltip } from "./labels";
import { MENU_CHOICE, menuContext, useMenuContext, useTextSelected } from "./menu";
import {
  failureKey,
  FailuresContext,
  failuresOf,
  isSeen,
  reasonOf,
  sameFailure,
  type Reason,
} from "./needs-you";
import { createOrphanScanStore, useOrphanScan, type OrphanScan, type OrphanScanStore } from "./orphan-scan";
import { OrphansScreen } from "./OrphansScreen";
import { OutputTabs } from "./OutputTabs";
import { useOutputTabs, type OutputTab } from "./tabs";
import { endedItems, type EndedItem } from "./release";
import { ReleaseSheet } from "./ReleaseSheet";
import { SelectionContext, useRowDoubleClick } from "./selectable";
import {
  foreignId,
  foreignToShow,
  resolve,
  sameSelection,
  selectedKey,
  targetOfLine,
  type Selection,
} from "./selection";
import { failureKeyOf, SelectedPanel } from "./SelectedPanel";
import { stopService } from "./services";
import { SettingsScreen } from "./SettingsScreen";
import { SidebarFooter } from "./SidebarFooter";
import { OPEN_FAILURE, OPEN_SETTINGS, openWorktree, revealWorktree, type Place } from "./settings";
import type { ForeignProcess } from "./protocol/ForeignProcess";
import type { MenuChoice } from "./protocol/MenuChoice";
import type { RepositoryStatus } from "./protocol/RepositoryStatus";
import type { ServiceStatus } from "./protocol/ServiceStatus";
import type { WorktreeStatus } from "./protocol/WorktreeStatus";
import { ContainerRow, foreignDetail, RemovedMark, ServiceRow, worktreeWhere } from "./Rows";
import { foreignWord, jobEndWord, runs, serviceEndWord } from "./state";
import { TitleBar } from "./TitleBar";
import { formatMoment } from "./time";
import { useOpening } from "./useOpening";
import { OutsideRepositoriesScreen, worktreeIsEmpty, WorktreeScreen } from "./WorktreeScreen";

/**
 * What the center shows: the Overview of every Service, one Worktree, the Jobs outside any Repository, the Orphans,
 * Doctor, or Settings. The Output drawer sits under the first 3. `focusEditor` sends the developer to the editor
 * field, because "Open in Editor" found none set.
 */
type View =
  | { kind: "overview" }
  | { kind: "worktree"; path: string }
  | { kind: "outside" }
  | { kind: "orphans" }
  | { kind: "doctor" }
  | { kind: "settings"; focusEditor: boolean };

/**
 * `doctor` is the store of the checks and `orphans` the one of the last dry run of `Gc`, a window makes its own unless a
 * test hands it one.
 */
export function App({
  store,
  doctor: given,
  orphans: givenOrphans,
}: {
  store: DaemonStore;
  doctor?: DoctorStore;
  orphans?: OrphanScanStore;
}) {
  const snapshot = useSyncExternalStore(store.subscribe, store.getSnapshot);
  const [view, setCurrentView] = useState<View>({ kind: "overview" });
  const [selection, setSelection] = useState<Selection | null>(null);
  // A failure to open a Worktree from the menu bar or from the context menu of a Worktree, shown above the center.
  const {
    error: openingFailure,
    run: runOpening,
    clear: clearOpening,
  } = useOpening(() => {
    setCurrentView({ kind: "settings", focusEditor: true });
    setSelection(null);
  });
  // Why the Stop of the context menu of a row was refused, shown in the same place.
  const [stopError, setStopError] = useState<string | null>(null);
  const openingError = openingFailure ?? stopError;
  // Another screen shows another set of items, so what was picked in the one before is no longer on show, nor why
  // something there failed.
  const setView = useCallback(
    (next: View): void => {
      setCurrentView(next);
      setSelection(null);
      clearOpening();
      setStopError(null);
    },
    [clearOpening],
  );
  // The entry of the Jobs outside any Repository is only there while one runs. When the last one ends under its open
  // screen, the Overview takes its place, as it does for a Worktree that is no longer reported, and what was picked
  // there goes with it. Kept while rendering, as React advises for state that follows a prop.
  if (
    view.kind === "outside" &&
    snapshot.kind === "status" &&
    snapshot.report.jobs_outside_repositories.length === 0
  ) {
    setView({ kind: "overview" });
  }
  // The context menu of a row reads the newest answer, which a callback made once would not see.
  const rowMenuOf = useRef<(target: Selection) => void>(() => undefined);
  const tabs = useOutputTabs(snapshot.kind === "status" ? snapshot : null);
  // Which ends are failures is Rust's to say, the rows and the drawer draw them from this.
  const failures = useMemo(
    () => (snapshot.kind === "status" ? failuresOf(snapshot.needsYou, snapshot.seen) : []),
    [snapshot],
  );
  const [doctor] = useState(() => given ?? createDoctorStore());
  const [orphanScan] = useState(() => givenOrphans ?? createOrphanScanStore());
  // The Worktree whose release sheet is open. The app holds it, since the status may stop reporting the Worktree once
  // it is released, and the screen that opened the sheet goes with it.
  const [releasing, setReleasing] = useState<{
    path: string;
    label: string;
    listed: boolean;
    branch: string | null;
    ended: EndedItem[];
    foreign: ForeignProcess[];
  } | null>(null);

  // The poller of the app keeps the snapshot current, the window only follows it.
  useEffect(() => store.start(), [store]);

  // When a Status last answered, which the screen of a Daemon that no longer answers well still names.
  const [lastAnswer, setLastAnswer] = useState<number | null>(null);
  // Kept while rendering, as React advises for state that follows a prop, so a failure never shows a stale time.
  if (snapshot.kind === "status" && snapshot.at !== lastAnswer) {
    setLastAnswer(snapshot.at);
  }

  // Doctor runs when the app enters "Daemon not running", not on each tick that finds it still not running.
  const notRunning = snapshot.kind === "no-daemon";
  useEffect(() => {
    if (notRunning) {
      void doctor.run(null);
    }
  }, [doctor, notRunning]);

  // The release banner reads the machine checks, and the sidebar counts the Orphans, so both run once when the Daemon
  // first answers, on no timer, rather than waiting for a visit to Doctor or the Orphans or a Refresh.
  const answering = snapshot.kind === "status";
  const launched = useRef(false);
  useEffect(() => {
    if (answering && !launched.current) {
      launched.current = true;
      void doctor.run(null);
      void orphanScan.run();
    }
  }, [doctor, orphanScan, answering]);

  // The menu refreshes without the window, so Rust says so. A scan of the Orphans asks the Daemon, so it waits for one.
  useTauriEvent(REFRESH_REQUESTED, () => {
    void doctor.refresh();
    if (answering) {
      void orphanScan.run();
    }
  });

  // The native menu sends Settings, which `⌘,` triggers.
  useEffect(() => {
    let stopped = false;
    let unlisten: (() => void) | null = null;
    void listen(OPEN_SETTINGS, () => {
      setView({ kind: "settings", focusEditor: false });
    }).then((off) => {
      if (stopped) {
        off();
      } else {
        unlisten = off;
      }
    });
    return () => {
      stopped = true;
      unlisten?.();
    };
  }, [setView]);

  // A clicked banner or line of the menu brings the window back on its item, selected in the center, or on the
  // Overview when it names none.
  useTauriEvent<Place | null>(OPEN_FAILURE, (place) => {
    if (place === null) {
      setView({ kind: "overview" });
      return;
    }
    switch (place.kind) {
      case "worktree":
        setView({ kind: "worktree", path: place.worktree });
        break;
      case "service":
        setView({ kind: "worktree", path: place.worktree });
        setSelection({ kind: "service", worktree: place.worktree, service: place.service });
        break;
      case "job":
        setView(place.worktree === null ? { kind: "outside" } : { kind: "worktree", path: place.worktree });
        setSelection({ kind: "job", id: place.id });
        break;
      default: {
        const unhandled: never = place;
        throw new Error(`unhandled place: ${JSON.stringify(unhandled)}`);
      }
    }
  });

  const needsYou = snapshot.kind === "status" ? snapshot.needsYou : [];
  const repositories = snapshot.kind === "status" ? snapshot.report.repositories : [];
  const worktrees = repositories.flatMap((repository) => repository.worktrees);
  // A Worktree that is no longer reported leaves the Overview in its place.
  const current =
    view.kind === "worktree" ? (worktrees.find((worktree) => worktree.path === view.path) ?? null) : null;

  // The Daemon may stop reporting what was picked, an ended Job it evicted for one.
  const selected = snapshot.kind === "status" ? resolve(selection, snapshot.report) : null;
  // The Worktree the Worktree menu acts on: the one of the item picked, else the one on screen.
  const inspected = selected === null ? current : selected.worktree;
  const failure = selected === null ? null : failureKeyOf(selected);
  const unseen = needsYou.flatMap((line) => failureKey(line) ?? []);
  const drawer = useDrawer(selected === null ? null : selectedKey(selected), unseen.length > 0);
  const { keep, release: stopWaiting } = drawer;
  const { pin } = tabs;
  const control = useMemo(
    () => ({
      selection,
      select: setSelection,
      // A double click has had its 2 clicks, so the drawer has nothing left to wait for.
      pin: (target: Selection) => {
        stopWaiting();
        pin(target);
      },
      keep,
      showMenu: (target: Selection) => {
        rowMenuOf.current(target);
      },
    }),
    [selection, pin, keep, stopWaiting],
  );
  const pinPicked = useCallback((): void => {
    if (selection !== null) {
      pin(selection);
    }
  }, [selection, pin]);
  useRowDoubleClick(pinPicked);
  const settings = view.kind === "settings";
  const checking = view.kind === "doctor";
  const orphans = view.kind === "orphans";
  const outside = view.kind === "outside";
  // The Output drawer sits under the screens that list items to pick. Settings, the Orphans and the checks list none,
  // nor do the Overview of a Daemon that knows nothing and a Worktree where nothing runs, as the mockup draws them.
  const emptyOverview = current === null && !outside && overviewIsEmpty(needsYou, worktrees);
  const nothingToPick = emptyOverview || (current !== null && worktreeIsEmpty(current));
  const drawn = snapshot.kind === "status" && !settings && !orphans && !checking && !nothingToPick;
  const textSelected = useTextSelected();
  useMenuContext(menuContext(selected, current, failure, unseen, textSelected, drawn));
  const release = (worktree: WorktreeStatus): void => {
    setReleasing({
      path: worktree.path,
      label: basename(worktree.path),
      listed: worktree.listed,
      branch: worktree.branch ?? null,
      ended: endedItems(worktree),
      foreign: worktree.foreign ?? [],
    });
  };

  const onMarkSeen = (key: FailureKey): void => {
    // Rust answers with a new update, so a mark that could not be saved still shows.
    store.markSeen(key).catch(() => undefined);
  };
  const onMarkUnseen = (key: FailureKey): void => {
    store.markUnseen(key).catch(() => undefined);
  };

  // A tab of an item the screen on show does not list takes the developer to the one that does, its Worktree or the
  // Jobs outside Repositories. The Overview lists the Services and what is in Needs you.
  const openTab = ({ selection: target, item }: OutputTab): void => {
    const listed = outside
      ? item.worktree === null
      : current === null
        ? item.kind === "service" ||
          item.kind === "compose" ||
          needsYou.some((line) => sameSelection(targetOfLine(line), target))
        : item.worktree?.path === current.path;
    if (!listed) {
      setView(item.worktree === null ? { kind: "outside" } : { kind: "worktree", path: item.worktree.path });
    }
    setSelection(target);
  };

  const showMenu = useContextMenu();
  const showRowMenu = (target: Selection): void => {
    const picked = snapshot.kind === "status" ? resolve(target, snapshot.report) : null;
    if (picked === null || snapshot.kind !== "status") {
      return;
    }
    const key = failureKeyOf(picked);
    // A Seen failure is still a failure, the marks are offered on failures only.
    const failed = key !== null && failures.some((known) => sameFailure(known, key));
    // Stop is offered where the drawer offers it: on a Service that runs and on an Isolated Compose service.
    const service =
      picked.kind === "service" && runs(picked.service)
        ? picked.service.service
        : picked.kind === "compose"
          ? picked.container.service
          : null;
    const cwd = picked.kind === "service" || picked.kind === "compose" ? picked.worktree.path : null;
    showMenu(
      rowMenu(
        picked,
        key === null || !failed
          ? null
          : {
              seen: isSeen(snapshot.seen, key),
              markSeen: () => {
                onMarkSeen(key);
              },
              markUnseen: () => {
                onMarkUnseen(key);
              },
            },
        service === null || cwd === null
          ? null
          : () => {
              setStopError(null);
              stopService(service, cwd)
                .catch((reason: unknown) => {
                  setStopError(failureMessage(reason));
                })
                .finally(() => {
                  // The Daemon may have changed whatever the answer says.
                  store.refresh().catch(() => undefined);
                });
            },
      ),
    );
  };
  useEffect(() => {
    rowMenuOf.current = showRowMenu;
  });
  const showWorktreeMenu = (worktree: WorktreeStatus): void => {
    showMenu(
      worktreeMenu(worktree, {
        openInEditor: () => {
          runOpening(openWorktree(worktree.path, "editor"));
        },
        openInTerminal: () => {
          runOpening(openWorktree(worktree.path, "terminal"));
        },
        reveal: () => {
          runOpening(revealWorktree(worktree.path));
        },
        check: () => {
          setView({ kind: "worktree", path: worktree.path });
          void doctor.run(worktree.path);
        },
        release: () => {
          release(worktree);
        },
      }),
    );
  };

  // Restart, Stop and Find in Output are carried out by the content of the drawer, which stays mounted while it is
  // collapsed and shows how they went.
  useTauriEvent<MenuChoice>(MENU_CHOICE, (choice) => {
    switch (choice) {
      case "overview":
        setView({ kind: "overview" });
        break;
      case "doctor":
        setView({ kind: "doctor" });
        break;
      case "orphans":
        setView({ kind: "orphans" });
        break;
      case "mark-seen":
        if (failure !== null) {
          onMarkSeen(failure);
        }
        break;
      case "release":
        if (inspected !== null) {
          release(inspected);
        }
        break;
      case "open-in-editor":
        if (inspected !== null) {
          runOpening(openWorktree(inspected.path, "editor"));
        }
        break;
      case "open-in-terminal":
        if (inspected !== null) {
          runOpening(openWorktree(inspected.path, "terminal"));
        }
        break;
      case "reveal-in-finder":
        if (inspected !== null) {
          runOpening(revealWorktree(inspected.path));
        }
        break;
      case "show-output":
        if (drawn) {
          drawer.toggle();
        }
        break;
      case "restart":
      case "stop":
      case "find-in-output":
        break;
      // Rust carries these out without the window, so it never sends them.
      case "settings":
      case "refresh":
      case "copy-logs-command":
      case "copy-path":
      case "copy-slug":
      case "copy-main-value":
      case "help":
        break;
      default: {
        const unhandled: never = choice;
        throw new Error(`unhandled choice: ${JSON.stringify(unhandled)}`);
      }
    }
  });

  // The Overview and a Worktree draw their own title line, with the controls of the toolbar at its end, so the toolbar
  // is left out.
  const titled = snapshot.kind === "status";
  // The notice of a Procly release that drifted, which any screen but those two shows above its content and they show
  // under their title line.
  const banner =
    snapshot.kind === "status" ? (
      <ReleaseBanner
        store={doctor}
        onOpenDoctor={() => {
          setView({ kind: "doctor" });
        }}
      />
    ) : null;
  const doctorRun = useDoctor(doctor, null);
  // Where the Doctor takes the developer from a failed check: the Orphans, and, when the `leased_ports` check fails, a
  // Foreign process the Status reports on a port of a Service of its own Worktree.
  const leasedPortsFailed =
    (doctorRun.kind === "report" || doctorRun.kind === "running") &&
    doctorRun.document?.checks.some((check) => check.name === "leased_ports" && check.status === "failed") ===
      true;
  const processToShow =
    snapshot.kind === "status" && leasedPortsFailed ? foreignToShow(snapshot.report) : null;
  const showProcess = (): void => {
    if (processToShow?.kind === "foreign") {
      setView({ kind: "worktree", path: processToShow.worktree });
      setSelection(processToShow);
      // A Foreign process is no failure, so the drawer that explains it does not open by itself.
      drawer.show();
    }
  };
  const orphanDryRun = useOrphanScan(orphanScan);
  const refresh = (): void => {
    // The poller answers with the effect, and a refresh asks for that answer now.
    store.refresh().catch(() => undefined);
  };
  const needEditor = (): void => {
    setView({ kind: "settings", focusEditor: true });
  };

  // Without a Daemon to read there is nothing for a sidebar or a drawer to hold, so the window is one screen.
  if (isBlocking(snapshot)) {
    return <DaemonStateScreen snapshot={snapshot} store={store} doctor={doctor} lastAnswer={lastAnswer} />;
  }

  return (
    <SelectionContext.Provider value={control}>
      <FailuresContext.Provider value={failures}>
        <div className="window">
          <nav className="pane sidebar" aria-label="Worktrees">
            <div className="drag-strip" data-tauri-drag-region />
            <Sidebar
              snapshot={snapshot}
              repositories={repositories}
              current={current}
              settings={settings}
              checking={checking}
              orphans={orphans}
              outside={outside}
              outsideJobs={snapshot.kind === "status" ? snapshot.report.jobs_outside_repositories.length : 0}
              updatedAt={snapshot.kind === "status" ? snapshot.at : null}
              doctor={doctorRun}
              orphanScan={orphanDryRun}
              needsYou={needsYou}
              onSelect={(path) => {
                setView({ kind: "worktree", path });
              }}
              onWorktreeMenu={showWorktreeMenu}
              onOverview={() => {
                setView({ kind: "overview" });
              }}
              onOrphans={() => {
                setView({ kind: "orphans" });
              }}
              onOutside={() => {
                setView({ kind: "outside" });
              }}
              onDoctor={() => {
                setView({ kind: "doctor" });
              }}
              onSettings={() => {
                setView({ kind: "settings", focusEditor: false });
              }}
            />
          </nav>
          <div className="workspace">
            <main className="pane center">
              {openingError === null ? null : (
                <p role="alert" className="error">
                  {openingError}
                </p>
              )}
              {view.kind === "settings" ? (
                <SettingsScreen focusEditor={view.focusEditor} />
              ) : view.kind === "orphans" && snapshot.kind === "status" ? (
                <OrphansScreen store={orphanScan} />
              ) : view.kind === "outside" && snapshot.kind === "status" ? (
                <OutsideRepositoriesScreen
                  jobs={snapshot.report.jobs_outside_repositories}
                  seen={snapshot.seen}
                  controls={
                    <RefreshControls snapshot={snapshot} store={store} doctor={doctor} orphans={orphanScan} />
                  }
                />
              ) : (
                <>
                  {titled ? null : (
                    <Toolbar snapshot={snapshot} store={store} doctor={doctor} orphans={orphanScan} />
                  )}
                  {titled ? null : banner}
                  {view.kind === "doctor" ? (
                    <DoctorScreen
                      store={doctor}
                      controls={
                        <RefreshControls
                          snapshot={snapshot}
                          store={store}
                          doctor={doctor}
                          orphans={orphanScan}
                        />
                      }
                      banner={banner}
                      onShowOrphans={() => {
                        setView({ kind: "orphans" });
                      }}
                      onShowProcess={processToShow === null ? null : showProcess}
                    />
                  ) : (
                    <Center
                      snapshot={snapshot}
                      current={current}
                      doctor={doctor}
                      banner={banner}
                      controls={
                        <RefreshControls
                          snapshot={snapshot}
                          store={store}
                          doctor={doctor}
                          orphans={orphanScan}
                        />
                      }
                      onRelease={release}
                      onNeedEditor={needEditor}
                    />
                  )}
                </>
              )}
            </main>
            {drawn ? (
              <Drawer
                drawer={drawer}
                tabs={
                  <OutputTabs
                    tabs={tabs.shown(snapshot.report, selection)}
                    selection={selection}
                    onOpen={openTab}
                    onPin={tabs.pin}
                    onClose={tabs.close}
                  />
                }
              >
                {selected === null ? (
                  <DrawerContent drawer={drawer}>
                    <p className="hint">
                      {outside ? "Select a Job." : "Select a Service or a Job to see its output."}
                    </p>
                  </DrawerContent>
                ) : (
                  <SelectedPanel
                    key={selectedKey(selected)}
                    drawer={drawer}
                    selected={selected}
                    at={snapshot.at}
                    seen={snapshot.seen}
                    onMarkSeen={onMarkSeen}
                    onChanged={refresh}
                  />
                )}
              </Drawer>
            ) : null}
          </div>
        </div>
        {releasing === null ? null : (
          <ReleaseSheet
            path={releasing.path}
            label={releasing.label}
            listed={releasing.listed}
            branch={releasing.branch}
            ended={releasing.ended}
            foreign={releasing.foreign}
            onClose={() => {
              setReleasing(null);
            }}
            onChanged={refresh}
          />
        )}
      </FailuresContext.Provider>
    </SelectionContext.Provider>
  );
}

interface RefreshProps {
  snapshot: DaemonSnapshot;
  store: DaemonStore;
  doctor: DoctorStore;
  orphans: OrphanScanStore;
}

/** When the poller last read a Status, and the button that asks it for another. */
function RefreshControls({ snapshot, store, doctor, orphans }: RefreshProps) {
  return (
    <>
      {snapshot.kind === "loading" ? null : (
        <span className="caption">{`Updated at ${formatMoment(snapshot.at, snapshot.at)}`}</span>
      )}
      <button
        type="button"
        className="button"
        onClick={() => {
          void store.refresh();
          void doctor.refresh();
          // The scan asks the Daemon, which a Daemon that does not answer cannot give.
          if (snapshot.kind === "status") {
            void orphans.run();
          }
        }}
      >
        Refresh
      </button>
    </>
  );
}

/** The controls above a screen that has no title line of its own yet. */
function Toolbar(props: RefreshProps) {
  return (
    <header className="toolbar">
      <RefreshControls {...props} />
    </header>
  );
}

/** "3 need you", "1 needs you": the size of Needs you, said on the Overview entry. */
function needsYouCount(count: number): string {
  return `${count} ${count === 1 ? "needs" : "need"} you`;
}

/** "1 Job", "2 Jobs": what the Outside Repositories entry holds, which is only drawn while a Job runs there. */
function jobsOutside(count: number): string {
  return `${count} ${count === 1 ? "Job" : "Jobs"}`;
}

function Sidebar({
  snapshot,
  repositories,
  current,
  settings,
  checking,
  orphans,
  outside,
  outsideJobs,
  updatedAt,
  doctor,
  orphanScan,
  needsYou,
  onSelect,
  onWorktreeMenu,
  onOverview,
  onOrphans,
  onOutside,
  onDoctor,
  onSettings,
}: {
  snapshot: DaemonSnapshot;
  repositories: RepositoryStatus[];
  current: WorktreeStatus | null;
  settings: boolean;
  checking: boolean;
  orphans: boolean;
  outside: boolean;
  /** How many Jobs started outside any Repository: the entry is drawn only when there is one. */
  outsideJobs: number;
  /** When the poller last read a Status, `null` while none was read. */
  updatedAt: number | null;
  /** The last run of doctor for the machine, which the footer counts the problems of. */
  doctor: DoctorState;
  /** The last dry run of `Gc`, which the footer counts the Orphans of. */
  orphanScan: OrphanScan;
  /** The items of Needs you, the same list the Overview pins on top. */
  needsYou: NeedsYou[];
  onSelect: (path: string) => void;
  /** Shows the context menu of a Worktree, which a right-click on its entry asks for. */
  onWorktreeMenu: (worktree: WorktreeStatus) => void;
  onOverview: () => void;
  onOrphans: () => void;
  onOutside: () => void;
  onDoctor: () => void;
  onSettings: () => void;
}) {
  return (
    <>
      <button
        type="button"
        className="row"
        aria-current={current === null && !settings && !orphans && !outside && !checking ? "true" : undefined}
        onClick={onOverview}
      >
        <span className="row-name">Overview</span>
        {needsYou.length === 0 ? null : <span className="row-count">{needsYouCount(needsYou.length)}</span>}
      </button>
      <SidebarWorktrees
        snapshot={snapshot}
        repositories={repositories}
        current={current}
        needsYou={needsYou}
        onSelect={onSelect}
        onMenu={onWorktreeMenu}
      />
      {outsideJobs === 0 ? null : (
        <section className="group" aria-labelledby="outside-repositories">
          <h2 id="outside-repositories" className="group-title">
            Outside Repositories
          </h2>
          <button
            type="button"
            className="row"
            aria-current={outside ? "true" : undefined}
            onClick={onOutside}
          >
            <span className="row-name">{jobsOutside(outsideJobs)}</span>
          </button>
        </section>
      )}
      <SidebarFooter
        updatedAt={updatedAt}
        doctor={doctor}
        orphans={orphanScan}
        checking={checking}
        orphansOpen={orphans}
        settings={settings}
        onDoctor={onDoctor}
        onOrphans={onOrphans}
        onSettings={onSettings}
      />
    </>
  );
}

function SidebarWorktrees({
  snapshot,
  repositories,
  current,
  needsYou,
  onSelect,
  onMenu,
}: {
  snapshot: DaemonSnapshot;
  repositories: RepositoryStatus[];
  current: WorktreeStatus | null;
  needsYou: NeedsYou[];
  onSelect: (path: string) => void;
  onMenu: (worktree: WorktreeStatus) => void;
}) {
  if (snapshot.kind === "loading") {
    return <p className="caption">Reading the Daemon…</p>;
  }
  if (repositories.length === 0) {
    return <p className="caption">No Worktree.</p>;
  }
  return (
    <>
      {repositories.map((repository) => (
        <section key={repository.git_common_dir} className="group">
          <h2 className="group-title">{repositoryLabel(repository.git_common_dir)}</h2>
          <ul className="list">
            {repository.worktrees.map((worktree) => (
              <li key={worktree.path}>
                <WorktreeEntry
                  worktree={worktree}
                  current={worktree.path === current?.path}
                  reason={reasonOf(needsYou, worktree.path)}
                  onSelect={onSelect}
                  onMenu={onMenu}
                />
              </li>
            ))}
          </ul>
        </section>
      ))}
    </>
  );
}

/** A Worktree of the sidebar: its label, and under it why it needs the developer when something does. */
function WorktreeEntry({
  worktree,
  current,
  reason,
  onSelect,
  onMenu,
}: {
  worktree: WorktreeStatus;
  /** Whether this Worktree is the one open in the center. */
  current: boolean;
  reason: Reason | null;
  onSelect: (path: string) => void;
  onMenu: (worktree: WorktreeStatus) => void;
}) {
  return (
    <button
      type="button"
      className="row row-worktree"
      title={worktreeTooltip(worktree)}
      aria-current={current ? "true" : undefined}
      onClick={() => {
        onSelect(worktree.path);
      }}
      onContextMenu={(event) => {
        // The native menu of the Worktree replaces the one of the webview. The center stays where it is.
        event.preventDefault();
        onMenu(worktree);
      }}
    >
      <span className="row-line">
        <span className="row-name">{worktreeLabel(worktree)}</span>
        <RemovedMark worktree={worktree} />
        {worktree.main ? <span className="caption row-legend">Main worktree</span> : null}
      </span>
      {reason === null ? null : (
        <span className={`row-reason tone-${reason.tone}`}>
          <GlyphMark glyph={reason.glyph} />
          <span className="row-reason-text">{reason.text}</span>
        </span>
      )}
    </button>
  );
}

function Center({
  snapshot,
  current,
  doctor,
  controls,
  banner,
  onRelease,
  onNeedEditor,
}: {
  snapshot: Exclude<DaemonSnapshot, BlockingSnapshot>;
  current: WorktreeStatus | null;
  doctor: DoctorStore;
  /** The end of the title line of the Overview or of a Worktree: when the answer was read, and Refresh. */
  controls: ReactNode;
  /** The notice the Overview or a Worktree draws under its title line, nothing when there is none. */
  banner: ReactNode;
  onRelease: (worktree: WorktreeStatus) => void;
  onNeedEditor: () => void;
}) {
  switch (snapshot.kind) {
    case "loading":
      return <p className="caption">Reading the Daemon…</p>;
    case "status":
      return current === null ? (
        <Overview
          repositories={snapshot.report.repositories}
          at={snapshot.at}
          needsYou={snapshot.needsYou}
          seen={snapshot.seen}
          controls={controls}
          banner={banner}
        />
      ) : (
        <WorktreeScreen
          worktree={current}
          at={snapshot.at}
          seen={snapshot.seen}
          doctor={doctor}
          controls={controls}
          banner={banner}
          onRelease={onRelease}
          onNeedEditor={onNeedEditor}
        />
      );
    default: {
      const unhandled: never = snapshot;
      throw new Error(`unhandled snapshot: ${JSON.stringify(unhandled)}`);
    }
  }
}

/** Whether the Overview has nothing to list: no line of Needs you, and no Service or Isolated Compose service anywhere. */
export function overviewIsEmpty(needsYou: NeedsYou[], worktrees: WorktreeStatus[]): boolean {
  return (
    needsYou.length === 0 &&
    worktrees.every((worktree) => worktree.services.length === 0 && (worktree.containers ?? []).length === 0)
  );
}

/** Whether a line of Needs you is this very Service, which is then listed there and not again among the Services. */
function pinnedIn(needsYou: NeedsYou[], worktree: WorktreeStatus, service: ServiceStatus): boolean {
  return needsYou.some(
    (line) =>
      line.kind === "service" &&
      line.worktree === worktree.path &&
      line.service === service.service &&
      line.started_at === service.started_at,
  );
}

/**
 * The title line with when the answer was read, then "Needs you" pinned on top, then the Services of every Worktree in
 * one list, each with the Worktree it runs in and its port, except those Needs you already holds: its Process services
 * and Groups, then its Isolated Compose services. `at` is when the answer was read, the day the times are compared
 * with. When nothing runs and nothing needs the developer, the Overview says how to have the agents start something.
 */
function Overview({
  repositories,
  at,
  needsYou,
  seen,
  controls,
  banner,
}: {
  repositories: RepositoryStatus[];
  at: number;
  needsYou: NeedsYou[];
  seen: FailureKey[];
  controls: ReactNode;
  banner: ReactNode;
}) {
  const worktrees = repositories.flatMap((repository) => repository.worktrees);
  const rows = worktrees.flatMap((worktree) => [
    ...worktree.services
      .filter((service) => !pinnedIn(needsYou, worktree, service))
      .map((service) => (
        <ServiceRow
          key={`${worktree.path}:${service.service}`}
          service={service}
          worktreePath={worktree.path}
          worktree={worktree}
          at={at}
          seen={seen}
        />
      )),
    ...(worktree.containers ?? []).map((container) => (
      <ContainerRow
        key={`${worktree.path}:${container.service}`}
        container={container}
        worktreePath={worktree.path}
        worktree={worktree}
      />
    )),
  ]);
  const nothingRuns = overviewIsEmpty(needsYou, worktrees);
  return (
    <section aria-label="Overview">
      <TitleBar title="Overview">{controls}</TitleBar>
      {banner}
      {nothingRuns ? (
        <NothingRunsYet />
      ) : (
        <>
          <NeedsYouSection lines={needsYou} worktrees={worktrees} />
          {rows.length === 0 ? null : (
            <div className="services">
              <h3 className="subtitle">
                <span className="row-name">Services</span>{" "}
                <span className="caption">every Worktree, without those above</span>
              </h3>
              <ul className="list">{rows}</ul>
            </div>
          )}
        </>
      )}
    </section>
  );
}

/** The Overview of a Daemon that knows no Service: what appears here, and the command that steers the agents to Procly. */
function NothingRunsYet() {
  return (
    <div className="state-column overview-empty">
      <BrandMark />
      <h3 className="title">Nothing is running yet</h3>
      <p className="muted">
        Your coding agents start Services and Jobs through Procly, and they appear here. To steer them to
        Procly, install the Guard and the Rules block in a Repository.
      </p>
      <CopyBox text="procly agent install" />
    </div>
  );
}

/** What the developer has to look at, pinned on top of the Overview: nothing is drawn when nothing needs them. */
function NeedsYouSection({ lines, worktrees }: { lines: NeedsYou[]; worktrees: WorktreeStatus[] }) {
  if (lines.length === 0) {
    return null;
  }
  return (
    <section aria-label="Needs you" className="needs-you">
      <h3 className="subtitle">
        <span className="row-name">Needs you</span>
      </h3>
      <ul className="list">
        {lines.map((line) => (
          <NeedsYouLine key={lineKey(line)} line={line} worktrees={worktrees} />
        ))}
      </ul>
    </section>
  );
}

function lineKey(line: NeedsYou): string {
  switch (line.kind) {
    case "service":
      return `service:${line.worktree}:${line.service}:${line.started_at}`;
    case "job":
      return `job:${line.id}`;
    case "foreign":
      return `foreign:${line.worktree}:${foreignId(line.process)}`;
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}

/**
 * A failure is picked like any row, and the drawer holds its Mark as Seen. A Foreign process is picked too, and the
 * drawer gives the command to stop it. A line that is Seen leaves Needs you, so a line here is never dimmed.
 */
function NeedsYouLine({ line, worktrees }: { line: NeedsYou; worktrees: WorktreeStatus[] }) {
  const target = targetOfLine(line);
  const whereOf = (path: string): { where: ReactNode; whereTitle: string } => {
    const worktree = worktrees.find((candidate) => candidate.path === path);
    return worktree === undefined ? { where: basename(path), whereTitle: path } : worktreeWhere(worktree);
  };
  switch (line.kind) {
    case "service": {
      const worktree = worktrees.find((candidate) => candidate.path === line.worktree);
      const port = worktree?.services.find((service) => service.service === line.service)?.port ?? null;
      return (
        <ItemRow
          target={target}
          seen={false}
          // A line of "Needs you" that is not a Foreign process is a failure: Rust put it there.
          state={serviceEndWord(line.end, true)}
          name={line.service}
          {...whereOf(line.worktree)}
          ports={port === null ? [] : [port]}
        />
      );
    }
    case "job":
      return (
        <ItemRow
          target={target}
          seen={false}
          state={jobEndWord(line.end, true)}
          name={line.command}
          mono
          {...(line.worktree === null ? { where: "outside Repositories" } : whereOf(line.worktree))}
        >
          <span className="caption mono">{line.id}</span>
        </ItemRow>
      );
    case "foreign":
      return (
        <ItemRow
          target={target}
          seen={false}
          state={foreignWord()}
          name={line.process.kind === "process" ? line.process.command : line.process.name}
          mono
          detail={foreignDetail(line.process)}
          detailWhole={line.process.kind === "process"}
          {...whereOf(line.worktree)}
          ports={line.process.ports}
        />
      );
    default: {
      const unhandled: never = line;
      throw new Error(`unhandled line: ${JSON.stringify(unhandled)}`);
    }
  }
}
